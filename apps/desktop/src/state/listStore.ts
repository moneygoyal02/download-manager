import {
  LIMITS,
  type DownloadSummary,
  type ListOrder,
  type ListParams,
  type ListResult,
  type ListSort,
} from "@dlm/protocol";
import { createStore, type StoreApi } from "zustand/vanilla";

import type { EngineConnection } from "../bridge/engine";
import { GROUP_STATES, type GroupId } from "./groups";
import { Keyed } from "./keyed";
import { Reader } from "./reader";

/** Which downloads the list holds, and in which order. */
export interface ListQuery {
  readonly group: GroupId;
  /** What the name or the address must hold. No characters: every download of the group. */
  readonly text: string;
  readonly sort: ListSort;
  readonly order: ListOrder;
}

/** The list as the page shows it when it was told nothing else: everything, the newest first. */
export const DEFAULT_QUERY: ListQuery = {
  group: "all",
  text: "",
  sort: "added",
  order: "descending",
};

/** The most rows the page holds of a list: one window of the engine. */
export const WINDOW_ROWS = LIMITS.listWindow;

/**
 * How many rows the page wants to hold beyond those that are looked at, on a side where the list
 * goes on. With fewer, another window is asked for around what is looked at.
 */
export const EDGE_ROWS = 100;

/** What the page holds of the list, without the rows themselves (`ListStore.rows`). */
export interface ListWindow {
  /** The list that is asked for. */
  readonly query: ListQuery;
  /**
   * `loading`: the engine has not answered for this list yet, and nothing is held of it.
   * `ready`: a window of it is held. `failed`: the last reading failed, and `failure` says why;
   * what was held before it is still held.
   */
  readonly phase: "loading" | "ready" | "failed";
  readonly failure: string | null;
  /** How many downloads match in all, as the engine last said. `null` until it has. */
  readonly matching: number | null;
  /** How many of them lie in front of the rows that are held. */
  readonly offset: number;
  /** The numbers of the downloads that are held, in the order of the list. */
  readonly order: readonly number[];
}

/**
 * The rows of one window of the list, the count of all that match, and the order of the window
 * as numbers (docs/phase-5b-plan.md, section 4.2).
 *
 * The engine sorts, filters and counts; the page holds at most 500 rows around what is looked
 * at, whatever the list holds. An event for a row that is held changes that row at once. An
 * event that can change which downloads match or where they stand makes the window out of date,
 * and it is read again, at most twice a second and only while the page can be seen.
 */
export class ListStore {
  /** Everything but the rows. */
  readonly window: StoreApi<ListWindow>;
  /** The rows that are held, by the number of their download. */
  readonly rows = new Keyed<number, DownloadSummary>();

  private readonly connection: EngineConnection;
  private readonly reader: Reader;
  /** Counts the lists that were asked for: an answer for an earlier one is dropped. */
  private generation = 0;
  /** Where the window that is wanted begins. */
  private wantedOffset = 0;
  /** Where the window begins that is being read at this moment, if one is. */
  private readingOffset: number | null = null;
  /** The rows that are looked at: the first, counted from 0 among all that match, and how many. */
  private looking = { first: 0, count: 0 };
  /**
   * The rows the engine told of while a window was being read. An answer and an event travel
   * separately: the answer may have been made before the change and arrive after the word of it.
   */
  private readonly toldMeanwhile = new Map<number, DownloadSummary>();

  constructor(connection: EngineConnection, visible: () => boolean) {
    this.connection = connection;
    this.window = createStore<ListWindow>()(() => ({
      query: DEFAULT_QUERY,
      phase: "loading",
      failure: null,
      matching: null,
      offset: 0,
      order: [],
    }));
    this.reader = new Reader({ read: () => this.readTheWindow(), visible });
  }

  /**
   * Asks for another list: another group, text, sort key or direction. What is held of the list
   * before is given up at once, and an answer that is still on its way for it is dropped when
   * it arrives.
   */
  setQuery(change: Partial<ListQuery>): void {
    const before = this.window.getState().query;
    const query: ListQuery = { ...before, ...change };
    if (
      query.group === before.group &&
      query.text === before.text &&
      query.sort === before.sort &&
      query.order === before.order
    ) {
      return;
    }
    this.generation += 1;
    this.wantedOffset = 0;
    this.looking = { first: 0, count: this.looking.count };
    this.rows.clear();
    this.window.setState({
      query,
      phase: "loading",
      failure: null,
      matching: null,
      offset: 0,
      order: [],
    });
    this.reader.atOnce();
  }

  /**
   * Says which rows are looked at: the first, counted from 0 among all that match, and how
   * many. When they come near the edge of what is held, a window around them is asked for.
   */
  lookAt(first: number, count: number): void {
    this.looking = { first: Math.max(0, Math.floor(first)), count: Math.max(0, Math.floor(count)) };
    this.followTheLook();
  }

  /** Reads the window again without waiting: nothing of it is known to be right any more. */
  readAgain(): void {
    this.reader.atOnce();
  }

  /** A download was put on record: it may belong to the list, and stand anywhere in it. */
  added(): void {
    this.reader.stale();
  }

  /** A download was taken off the record. */
  removed(): void {
    this.reader.stale();
  }

  /**
   * The row of a download changed. A row that is held is changed at once, and the window is
   * read again only if the change can have altered which downloads match or where they stand:
   * the state, the value the list is sorted by, or what the text is looked for in. Of a
   * download whose row is not held the page does not know what it was before, so the window is
   * read again for it.
   *
   * A change that arrives while a window is being read may be newer than the answer that is on
   * its way. The row keeps what it was told when that answer comes, and the window is read
   * once more, so that what is held in the end is not older than the change.
   *
   * Says whether the counts can have changed: the state did, or the row is not held.
   */
  updated(row: DownloadSummary): boolean {
    if (this.readingOffset !== null) {
      // No more rows are kept for it than a window holds, however long the answer takes.
      if (this.toldMeanwhile.size < WINDOW_ROWS || this.toldMeanwhile.has(row.id)) {
        this.toldMeanwhile.set(row.id, row);
      }
      this.reader.stale();
    }
    const held = this.rows.get(row.id);
    if (held === undefined) {
      this.reader.stale();
      return true;
    }
    if (sameRow(held, row)) {
      // A write that changed nothing a row says, a digest for one: nobody is told.
      return false;
    }
    this.rows.set(row.id, row);
    const stateChanged = held.state !== row.state;
    if (stateChanged || this.placeMayHaveChanged(held, row)) {
      this.reader.stale();
    }
    return stateChanged;
  }

  /** What is held may be out of date in any way: events were lost. */
  everythingIsStale(): void {
    this.reader.stale();
  }

  /** The page can be seen again. */
  shown(): void {
    this.reader.shown();
  }

  /** The page cannot be seen: nothing is read until it can. */
  hidden(): void {
    this.reader.hidden();
  }

  /** The engine could not be followed: the list says so until it is read again. */
  failed(failure: string): void {
    this.window.setState({ phase: "failed", failure });
  }

  /** Whether a reading is under way or waited for. */
  isBusy(): boolean {
    return this.reader.isBusy();
  }

  /**
   * Whether a change of a row, its state apart, can have altered whether the download matches
   * the list that is asked for, or where it stands in it.
   */
  private placeMayHaveChanged(before: DownloadSummary, after: DownloadSummary): boolean {
    const { query } = this.window.getState();
    const named = before.file_name !== after.file_name;
    if (query.text !== "" && (named || before.url !== after.url)) {
      return true;
    }
    switch (query.sort) {
      case "added":
        return before.added_at !== after.added_at;
      case "name":
        return named;
      case "size":
        return before.total_size !== after.total_size;
      case "state":
        return false;
      case "completed":
        return before.completed_at !== after.completed_at;
    }
  }

  /** Where a window begins that lies around the rows that are looked at. */
  private offsetAroundTheLook(matching: number | null): number {
    const middle = this.looking.first + this.looking.count / 2;
    let offset = Math.max(0, Math.floor(middle - WINDOW_ROWS / 2));
    if (matching !== null) {
      // A window that begins near the end of the list would be held half empty.
      offset = Math.min(offset, Math.max(0, matching - WINDOW_ROWS));
    }
    return offset;
  }

  /** Asks for another window if the rows that are looked at are near the edge of what is held. */
  private followTheLook(): void {
    const { phase, matching, offset, order } = this.window.getState();
    if (phase !== "ready" || matching === null) {
      // Nothing is held of this list yet: the window that is on its way begins at its start.
      return;
    }
    const first = Math.min(this.looking.first, Math.max(0, matching - 1));
    const end = Math.min(this.looking.first + this.looking.count, matching);
    const heldEnd = offset + order.length;
    const roomInFront = offset === 0 || first - offset >= EDGE_ROWS;
    const roomBehind = heldEnd >= matching || heldEnd - end >= EDGE_ROWS;
    if (roomInFront && roomBehind) {
      return;
    }
    const wanted = this.offsetAroundTheLook(matching);
    // The window that is held may be the best there is, at an end of the list; and the one
    // that is wanted may be on its way already.
    if (wanted === offset || wanted === this.readingOffset) {
      return;
    }
    this.wantedOffset = wanted;
    this.reader.atOnce();
  }

  private params(query: ListQuery, offset: number): ListParams {
    const states = GROUP_STATES[query.group];
    return {
      ...(states === null ? {} : { states: [...states] }),
      ...(query.text === "" ? {} : { text: query.text }),
      sort: query.sort,
      order: query.order,
      offset,
      length: WINDOW_ROWS,
    };
  }

  private async readTheWindow(): Promise<void> {
    const generation = this.generation;
    const offset = this.wantedOffset;
    const { query } = this.window.getState();
    let result: ListResult;
    this.readingOffset = offset;
    this.toldMeanwhile.clear();
    try {
      result = await this.connection.call("downloads.list", this.params(query, offset));
    } catch (error) {
      if (generation === this.generation) {
        this.window.setState({ phase: "failed", failure: messageOf(error) });
      }
      return;
    } finally {
      this.readingOffset = null;
    }
    if (generation !== this.generation) {
      // The list this answer is for was left while the answer was on its way.
      return;
    }
    this.take(result, offset);
  }

  private take(result: ListResult, offset: number): void {
    this.rows.replace(
      // A row that was told of while this answer was on its way is as it was told.
      result.rows.map((row) => [row.id, this.toldMeanwhile.get(row.id) ?? row] as const),
      sameRow,
    );
    const before = this.window.getState();
    const order = result.rows.map((row) => row.id);
    this.window.setState({
      phase: "ready",
      failure: null,
      matching: result.matching,
      offset,
      order: sameNumbers(before.order, order) ? before.order : order,
    });
    // The look may have moved on while the answer was on its way, and the list may have
    // become shorter than where this window begins.
    this.followTheLook();
  }
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function sameNumbers(left: readonly number[], right: readonly number[]): boolean {
  return left.length === right.length && left.every((value, index) => value === right[index]);
}

/** Whether two rows say the same of their download, field by field. */
function sameRow(left: DownloadSummary, right: DownloadSummary): boolean {
  const leftKeys = Object.keys(left) as (keyof DownloadSummary)[];
  if (leftKeys.length !== Object.keys(right).length) {
    return false;
  }
  return leftKeys.every((key) => left[key] === right[key]);
}

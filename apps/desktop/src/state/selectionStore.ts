import { LIMITS, type DownloadState, type DownloadSummary } from "@dlm/protocol";
import { createStore, type StoreApi } from "zustand/vanilla";

/**
 * The most downloads that are selected one by one: as many as one request names. More than
 * that is selected as everything the list holds, without a number for each.
 */
export const MOST_SELECTED = LIMITS.many;

/** What is selected in the list, and where the keys are. */
export interface Selection {
  /**
   * The downloads that are selected one by one, by their numbers, each with its row as the
   * engine last told it. A selected download may have left the rows the list holds.
   */
  readonly rows: ReadonlyMap<number, DownloadSummary>;
  /**
   * Everything the list holds as it is asked for is selected, in place of downloads one by one:
   * also the rows the page has never read.
   */
  readonly everything: boolean;
  /** The download the keys are on, with its row. */
  readonly cursor: DownloadSummary | null;
}

/** What a command is for. */
export type Targets =
  | { readonly kind: "none" }
  | {
      readonly kind: "some";
      readonly rows: readonly DownloadSummary[];
      /** Nothing is selected, and the command is for the download the keys are on. */
      readonly byTheKeys: boolean;
    }
  | { readonly kind: "everything" };

/**
 * What a command is for: the selection, and where nothing is selected, the download the keys
 * are on.
 */
export function targetsOf(selection: Selection): Targets {
  if (selection.everything) {
    return { kind: "everything" };
  }
  if (selection.rows.size > 0) {
    return { kind: "some", rows: [...selection.rows.values()], byTheKeys: false };
  }
  if (selection.cursor !== null) {
    return { kind: "some", rows: [selection.cursor], byTheKeys: true };
  }
  return { kind: "none" };
}

/** Whether a download is selected. */
export function isSelected(selection: Selection, id: number): boolean {
  return selection.everything || selection.rows.has(id);
}

const NOTHING: Selection = { rows: new Map(), everything: false, cursor: null };

/** What an event changes of the selection, gathered before anybody is told. */
interface Change {
  rows?: ReadonlyMap<number, DownloadSummary>;
  cursor?: DownloadSummary | null;
}

/**
 * The selection of the list (docs/phase-5b-plan.md, section 4.4). Downloads are selected by
 * their numbers, never by their places: a list is read again while it is looked at, and a place
 * holds another download afterwards.
 *
 * The rows of what is selected are kept here, as the engine last told them, so that the page
 * knows what a command would do to a download that has left the rows the list holds, and can
 * say when a download somebody follows changes its state.
 */
export class SelectionStore {
  readonly state: StoreApi<Selection>;

  constructor() {
    this.state = createStore<Selection>()(() => NOTHING);
  }

  /** Selects one download and no other. */
  only(row: DownloadSummary): void {
    this.state.setState({ rows: new Map([[row.id, row]]), everything: false });
  }

  /**
   * Selects these downloads and no others. Says whether it did: more than can be selected one
   * by one are not.
   */
  these(rows: readonly DownloadSummary[]): boolean {
    if (rows.length > MOST_SELECTED) {
      return false;
    }
    this.state.setState({ rows: new Map(rows.map((row) => [row.id, row])), everything: false });
    return true;
  }

  /**
   * Selects a download that is not selected, and takes one that is out of the selection. Says
   * whether it did. It does nothing while everything is selected, which has no numbers to take
   * one out of, and nothing where no further download can be selected one by one.
   */
  toggle(row: DownloadSummary): boolean {
    const { rows, everything } = this.state.getState();
    if (everything) {
      return false;
    }
    const next = new Map(rows);
    if (!next.delete(row.id)) {
      if (next.size >= MOST_SELECTED) {
        return false;
      }
      next.set(row.id, row);
    }
    this.state.setState({ rows: next });
    return true;
  }

  /** Selects everything the list holds as it is asked for. */
  everything(): void {
    this.state.setState({ rows: new Map(), everything: true });
  }

  /** Selects nothing. The keys stay where they are. */
  clear(): void {
    const { rows, everything } = this.state.getState();
    if (rows.size > 0 || everything) {
      this.state.setState({ rows: new Map(), everything: false });
    }
  }

  /** Says which download the keys are on. */
  setCursor(row: DownloadSummary | null): void {
    if (this.state.getState().cursor !== row) {
      this.state.setState({ cursor: row });
    }
  }

  /**
   * The row of a download changed. Where the download is selected or has the keys, its row is
   * kept as it is now. Returns the state it was in before, if somebody follows it in that way
   * and its state changed, and `null` otherwise.
   */
  updated(row: DownloadSummary): DownloadState | null {
    const { rows, cursor } = this.state.getState();
    const selected = rows.get(row.id);
    const hasTheKeys = cursor?.id === row.id;
    const before = selected ?? (hasTheKeys ? cursor : undefined);
    if (before === undefined) {
      return null;
    }
    const change: Change = {};
    if (selected !== undefined) {
      const next = new Map(rows);
      next.set(row.id, row);
      change.rows = next;
    }
    if (hasTheKeys) {
      change.cursor = row;
    }
    this.state.setState(change);
    return before.state === row.state ? null : before.state;
  }

  /** A download was taken off the record: it is selected no longer, and the keys are on none. */
  removed(id: number): void {
    const { rows, cursor } = this.state.getState();
    const change: Change = {};
    if (rows.has(id)) {
      const next = new Map(rows);
      next.delete(id);
      change.rows = next;
    }
    if (cursor?.id === id) {
      change.cursor = null;
    }
    if (change.rows !== undefined || change.cursor !== undefined) {
      this.state.setState(change);
    }
  }

  /**
   * The list was read again: what it holds of a selected download is newer than what was kept
   * of it. `rowOf` gives the row of a download the list holds, and nothing for one it does not.
   */
  refreshed(rowOf: (id: number) => DownloadSummary | undefined): void {
    const { rows, cursor } = this.state.getState();
    let next: Map<number, DownloadSummary> | null = null;
    for (const [id, kept] of rows) {
      const read = rowOf(id);
      if (read !== undefined && read !== kept) {
        next ??= new Map(rows);
        next.set(id, read);
      }
    }
    const change: Change = {};
    if (next !== null) {
      change.rows = next;
    }
    if (cursor !== null) {
      const read = rowOf(cursor.id);
      if (read !== undefined && read !== cursor) {
        change.cursor = read;
      }
    }
    if (change.rows !== undefined || change.cursor !== undefined) {
      this.state.setState(change);
    }
  }
}

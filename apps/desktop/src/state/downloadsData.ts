import type { EngineConnection } from "../bridge/engine";
import { Announcer } from "./announcer";
import { CommandRunner } from "./commandRunner";
import { CountsStore } from "./countsStore";
import { ListStore } from "./listStore";
import { nameOf } from "./names";
import { ProgressStore } from "./progressStore";
import { SelectionStore } from "./selectionStore";
import type { Visibility } from "./visibility";

/**
 * The page's data about the downloads, and what keeps it right: the list, the counts and the
 * numbers at work (docs/phase-5b-plan.md, sections 4.2 and 4.3). No component is needed for
 * any of it.
 *
 * **While the page can be seen** it follows the downloads and their numbers. An event for a row
 * that is held changes that row; an event that can change which downloads there are, or how
 * many of a state, makes the list and the counts out of date, and they are read again, at most
 * twice a second however many events arrive.
 *
 * **While it cannot be seen** it follows neither and asks for nothing: the engine is told to
 * stop sending both, and makes no numbers for a page nobody looks at. When the page is seen
 * again it follows first and reads then, so that no change falls between the two.
 *
 * **When the engine says that events were lost,** nothing the page holds is known to be right:
 * the numbers are forgotten, and the list and the counts are read again.
 *
 * **What is selected** is held here too, by the numbers of the downloads, with what a command
 * did and what is said of it (docs/phase-5b-plan.md, section 4.4). A download that is selected,
 * or has the keys, is followed: when its state changes, that is said to whoever listens.
 */
export class DownloadsData {
  readonly list: ListStore;
  readonly counts: CountsStore;
  readonly progress: ProgressStore;
  readonly selection: SelectionStore;
  readonly commands: CommandRunner;
  readonly announcer: Announcer;

  private readonly connection: EngineConnection;
  private readonly visibility: Visibility;
  private started = false;
  /** Counts the starts and the stops, so that a start that was overtaken by a stop ends. */
  private run = 0;
  /** Whether the page is to follow the downloads: it can be seen, and has been started. */
  private following = false;
  /**
   * Whether the engine is being followed, so that what is read is kept right by what arrives.
   * Nothing is read before that: what the list is asked for meanwhile is read when it holds.
   */
  private mayRead = false;
  /** Counts every turn from seen to unseen and back, so that a turn that was overtaken ends. */
  private turn = 0;
  /** What ends the listeners of the events that are followed while the page can be seen. */
  private listeners: (() => void)[] = [];
  /** What ends everything else that `start` began. */
  private endings: (() => void)[] = [];

  constructor(connection: EngineConnection, visibility: Visibility) {
    this.connection = connection;
    this.visibility = visibility;
    const mayRead = () => this.mayRead && visibility.isVisible();
    this.list = new ListStore(connection, mayRead);
    this.counts = new CountsStore(connection, mayRead);
    this.progress = new ProgressStore();
    this.selection = new SelectionStore();
    this.commands = new CommandRunner(connection);
    this.announcer = new Announcer();
    this.list.window.subscribe((now, before) => {
      // Another group or another text is another set of downloads. What was selected of the
      // one before may not be in it, and a command must not reach what nobody sees.
      if (now.query.group !== before.query.group || now.query.text !== before.query.text) {
        this.selection.clear();
      }
      // What the list has read of a selected download is newer than what was kept of it.
      if (now.phase === "ready") {
        this.selection.refreshed((id) => this.list.rows.get(id));
      }
    });
  }

  /**
   * Begins to keep the data right, once: a call while it is being kept right does nothing. It
   * does not reject: where the engine cannot be followed, the list says so.
   */
  async start(): Promise<void> {
    if (this.started) {
      return;
    }
    this.started = true;
    this.run += 1;
    const run = this.run;
    let endLost: () => void;
    try {
      // Sent under no topic: listening is all there is to do, and nothing is asked for it.
      endLost = await this.connection.on("events.lost", () => {
        this.lost();
      });
    } catch (error) {
      if (run === this.run) {
        // Nothing was begun: a later call begins from nothing.
        this.started = false;
        this.list.failed(messageOf(error));
      }
      return;
    }
    if (run !== this.run) {
      // It was stopped before it had begun.
      endLost();
      return;
    }
    this.endings.push(
      endLost,
      this.visibility.onChange((visible) => {
        if (visible) {
          void this.seen();
        } else {
          this.unseen();
        }
      }),
    );
    if (this.visibility.isVisible()) {
      await this.seen();
    }
  }

  /**
   * Tries again what failed, for a user who asks for it: to follow the engine where it is not
   * followed, and to read the list and the counts where it is. A page that cannot be seen
   * tries nothing; it follows and reads when it is seen.
   */
  async tryAgain(): Promise<void> {
    if (!this.started) {
      await this.start();
      return;
    }
    if (!this.visibility.isVisible()) {
      return;
    }
    if (!this.following) {
      await this.seen();
      return;
    }
    this.list.readAgain();
    this.counts.readAgain();
  }

  /** Ends everything `start` began. The data stays as it is. */
  stop(): void {
    this.unseen();
    for (const end of this.endings.splice(0)) {
      end();
    }
    this.started = false;
    this.run += 1;
  }

  private async seen(): Promise<void> {
    if (this.following) {
      return;
    }
    this.following = true;
    this.turn += 1;
    const turn = this.turn;

    const begun = await Promise.allSettled([
      this.connection.on("download.added", () => {
        this.list.added();
        this.counts.stale();
      }),
      this.connection.on("download.updated", (row) => {
        // A download that is selected or has the keys is followed: a change of its state is
        // said. Of every other download the row on screen says what there is to say.
        if (this.selection.updated(row) !== null) {
          this.announcer.stateChanged(row.id, nameOf(row), row.state);
        }
        if (this.list.updated(row)) {
          this.counts.stale();
        }
      }),
      this.connection.on("download.removed", (row) => {
        this.selection.removed(row.id);
        this.list.removed();
        this.counts.stale();
      }),
      this.connection.on("download.progress", (data) => {
        this.progress.message(data);
      }),
    ]);
    const listeners: (() => void)[] = [];
    let failure: string | null = null;
    for (const outcome of begun) {
      if (outcome.status === "fulfilled") {
        listeners.push(outcome.value);
      } else {
        failure ??= messageOf(outcome.reason);
      }
    }

    if (turn !== this.turn || failure !== null) {
      // The page was hidden again while the engine was being told, or the engine could not be
      // told: nothing stays behind that listens.
      for (const end of listeners) {
        end();
      }
      if (turn === this.turn && failure !== null) {
        this.following = false;
        this.list.failed(failure);
      }
      return;
    }
    this.listeners = listeners;
    // Followed first and read then, so that no change falls between the two. What the list
    // was asked for before this is read with it, once.
    this.mayRead = true;
    this.list.readAgain();
    this.counts.readAgain();
  }

  private unseen(): void {
    if (!this.following) {
      return;
    }
    this.following = false;
    this.mayRead = false;
    this.turn += 1;
    for (const end of this.listeners.splice(0)) {
      end();
    }
    // The numbers of a moment ago are not the numbers of the moment the page is seen again.
    this.progress.clear();
    this.list.hidden();
    this.counts.hidden();
    // Nor is what waited to be said: the page says what is so when it is seen again.
    this.announcer.forget();
  }

  private lost(): void {
    this.progress.clear();
    this.list.everythingIsStale();
    this.counts.stale();
  }
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

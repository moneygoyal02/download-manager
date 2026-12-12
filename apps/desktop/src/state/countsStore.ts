import type { DownloadCounts } from "@dlm/protocol";
import { createStore, type StoreApi } from "zustand/vanilla";

import type { EngineConnection } from "../bridge/engine";
import { Reader } from "./reader";

export interface CountsState {
  /** How many downloads are on record in each state, as the engine last said. `null` until it has. */
  readonly counts: DownloadCounts | null;
  /** Why the last reading failed, if it did. What was read before it is still held. */
  readonly failure: string | null;
}

/**
 * The counts of the groups beside the list and of the status bar: one request, read again when
 * a download was added, removed or entered another state, at most twice a second and only
 * while the page can be seen (docs/phase-5b-plan.md, section 4.2). No event carries counts.
 */
export class CountsStore {
  readonly state: StoreApi<CountsState>;

  private readonly connection: EngineConnection;
  private readonly reader: Reader;

  constructor(connection: EngineConnection, visible: () => boolean) {
    this.connection = connection;
    this.state = createStore<CountsState>()(() => ({ counts: null, failure: null }));
    this.reader = new Reader({ read: () => this.readTheCounts(), visible });
  }

  /** Reads the counts again without waiting. */
  readAgain(): void {
    this.reader.atOnce();
  }

  /** Something happened that can have changed a count. */
  stale(): void {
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

  /** Whether a reading is under way or waited for. */
  isBusy(): boolean {
    return this.reader.isBusy();
  }

  private async readTheCounts(): Promise<void> {
    try {
      const counts = await this.connection.call("downloads.counts");
      this.state.setState({ counts, failure: null });
    } catch (error) {
      this.state.setState({ failure: error instanceof Error ? error.message : String(error) });
    }
  }
}

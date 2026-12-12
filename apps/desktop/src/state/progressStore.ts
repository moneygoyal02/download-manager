import type { ProgressData } from "@dlm/protocol";
import { createStore, type StoreApi } from "zustand/vanilla";

import { Keyed } from "./keyed";

/** The numbers of one download at work, as the engine last sent them. */
export interface Numbers {
  /** Bytes that have arrived and were handed to the writer: ahead of what is on record. */
  readonly bytesDone: number;
  readonly bytesPerSecond: number;
  readonly connections: number;
}

/** What the last message said of all the downloads it named, taken together. */
export interface Totals {
  /** When the engine read the numbers, in milliseconds since 1970. */
  readonly at: number;
  /** How many downloads the message named. */
  readonly downloads: number;
  /** Their rates, added up. */
  readonly bytesPerSecond: number;
}

/**
 * The most downloads whose numbers are kept. At most five are at work at once; the numbers of a
 * download that has ended are of no use, and are pushed out by those of the ones that follow.
 */
export const NUMBERS_KEPT = 64;

/**
 * The numbers of the downloads at work (docs/phase-5b-plan.md, section 4.3). A message changes
 * three numbers of each download it names, and whoever shows one download hears of that one.
 * Nothing is computed between two messages: what is shown is what the engine sent.
 *
 * The numbers of a download are of use while it is at work; a row at rest shows its record.
 * So nothing here asks whether a download still is at work: the numbers of at most
 * `NUMBERS_KEPT` downloads are kept, those that were named last, and all of them are forgotten
 * when the page stops following the numbers.
 */
export class ProgressStore {
  /** The numbers by the number of their download. */
  readonly numbers = new Keyed<number, Numbers>();
  /** What the last message added up to. `null` while no message has arrived. */
  readonly totals: StoreApi<{ readonly last: Totals | null }>;

  constructor() {
    this.totals = createStore<{ readonly last: Totals | null }>()(() => ({ last: null }));
  }

  /** Takes one message of the engine. */
  message(data: ProgressData): void {
    let bytesPerSecond = 0;
    for (const [id, bytesDone, rate, connections] of data.rows) {
      this.numbers.set(id, { bytesDone, bytesPerSecond: rate, connections });
      bytesPerSecond += rate;
    }
    while (this.numbers.size > NUMBERS_KEPT) {
      const oldest = this.numbers.oldestKey();
      if (oldest === undefined) {
        break;
      }
      this.numbers.delete(oldest);
    }
    this.totals.setState({
      last: { at: data.t, downloads: data.rows.length, bytesPerSecond },
    });
  }

  /** Forgets every number: the page no longer follows them, or may have missed some. */
  clear(): void {
    this.numbers.clear();
    if (this.totals.getState().last !== null) {
      this.totals.setState({ last: null });
    }
  }
}

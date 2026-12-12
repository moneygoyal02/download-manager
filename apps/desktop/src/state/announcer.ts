import type { DownloadState } from "@dlm/protocol";
import { createStore, type StoreApi } from "zustand/vanilla";

/** How long changes of state are gathered before they are said, in milliseconds. */
export const SAID_AFTER_MS = 500;

/** How many changes of state are said one by one. More than that are said as a count. */
export const SAID_ONE_BY_ONE = 3;

/** How many of the last things that were said stay in the document. */
export const SAID_KEPT = 4;

/** What is said: a text, the state one download has come to, or how many came to which. */
export type Words =
  | { readonly kind: "text"; readonly text: string }
  | {
      readonly kind: "state";
      /** What the download is called. */
      readonly name: string;
      readonly state: DownloadState;
    }
  | {
      readonly kind: "states";
      /** How many downloads changed their state. */
      readonly count: number;
      /** How many of them are in each state now, in the order in which the states came up. */
      readonly byState: readonly (readonly [DownloadState, number])[];
    };

/**
 * One thing that is said to whoever listens to the page and does not look at it. Each has a
 * number of its own, so that the same words said twice are two sayings.
 */
export type Said = Words & { readonly serial: number };

/**
 * What the page says to a screen reader beside what it shows: what a command did, and that a
 * download somebody follows has changed its state (docs/phase-5b-plan.md, section 4.11). The
 * numbers of a download are said to nobody.
 *
 * A download can pass through three states in a second, and a command can change a thousand
 * downloads at once. So changes are gathered for half a second: of one download only the state
 * it is in at the end is said, and of more than three downloads how many changed and to what.
 * A timer runs only while something waits to be said.
 */
export class Announcer {
  /** The last things that were said, the newest last. */
  readonly said: StoreApi<{ readonly messages: readonly Said[] }>;

  private serial = 0;
  /** The downloads whose state changed and has not been said, each with its last state. */
  private readonly waiting = new Map<number, { name: string; state: DownloadState }>();
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor() {
    this.said = createStore<{ readonly messages: readonly Said[] }>()(() => ({ messages: [] }));
  }

  /** Says a text, at once. */
  say(text: string): void {
    this.add({ kind: "text", text });
  }

  /** A download somebody follows is in another state than before. */
  stateChanged(id: number, name: string, state: DownloadState): void {
    // Taken out first, so that the download stands behind those that changed before it.
    this.waiting.delete(id);
    this.waiting.set(id, { name, state });
    this.timer ??= setTimeout(() => {
      this.timer = null;
      this.sayTheChanges();
    }, SAID_AFTER_MS);
  }

  /** Lets go of what waits to be said: the page cannot be seen, and nothing of it is current. */
  forget(): void {
    this.waiting.clear();
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private sayTheChanges(): void {
    const changed = [...this.waiting.values()];
    this.waiting.clear();
    if (changed.length <= SAID_ONE_BY_ONE) {
      for (const { name, state } of changed) {
        this.add({ kind: "state", name, state });
      }
      return;
    }
    const byState = new Map<DownloadState, number>();
    for (const { state } of changed) {
      byState.set(state, (byState.get(state) ?? 0) + 1);
    }
    this.add({ kind: "states", count: changed.length, byState: [...byState] });
  }

  private add(words: Words): void {
    this.serial += 1;
    const messages = [...this.said.getState().messages, { ...words, serial: this.serial }];
    this.said.setState({ messages: messages.slice(-SAID_KEPT) });
  }
}

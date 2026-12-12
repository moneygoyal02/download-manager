/**
 * How often what is held is read again because of what arrived: at most twice a second
 * (docs/phase-5b-plan.md, section 4.2).
 */
export const STALE_READ_INTERVAL_MS = 500;

export interface ReaderOptions {
  /**
   * Reads what the reader is for and puts it where it belongs. It says for itself what a
   * failure is and does not reject.
   */
  read: () => Promise<void>;
  /** Whether the page can be seen at this moment. A page that cannot asks for nothing. */
  visible: () => boolean;
  /** The least time between two readings that only an event asked for, in milliseconds. */
  interval?: number;
}

/**
 * Decides when something the page holds is read from the engine again.
 *
 * An event that makes it out of date says so in constant time (`stale`), and however many of
 * them arrive, they cost a bounded number of readings: the first is made at once, and the next
 * no sooner than the interval after it began. What the user asks for, another list or another
 * part of it, is read without that wait (`atOnce`). One reading is under way at a time; what
 * was asked for meanwhile is read when it has come back. Nothing is read while the page cannot
 * be seen, and nothing runs when nothing arrived: a reader at rest has no timer.
 */
export class Reader {
  private readonly read: () => Promise<void>;
  private readonly visible: () => boolean;
  private readonly interval: number;
  private wanted: "nothing" | "when_due" | "at_once" = "nothing";
  private reading = false;
  private lastBegun = Number.NEGATIVE_INFINITY;
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor(options: ReaderOptions) {
    this.read = options.read;
    this.visible = options.visible;
    this.interval = options.interval ?? STALE_READ_INTERVAL_MS;
  }

  /** Something arrived that makes what is held out of date. */
  stale(): void {
    if (this.wanted === "nothing") {
      this.wanted = "when_due";
    }
    this.go();
  }

  /** What is wanted is another thing than what is held, or nothing is held yet. */
  atOnce(): void {
    this.wanted = "at_once";
    this.go();
  }

  /** The page can be seen again: what was wanted while it could not is read now. */
  shown(): void {
    this.go();
  }

  /** The page cannot be seen. What is wanted stays wanted, and no timer waits for it. */
  hidden(): void {
    this.forgetTheTimer();
  }

  /** Whether a reading is under way or waited for. */
  isBusy(): boolean {
    return this.reading || this.wanted !== "nothing";
  }

  private go(): void {
    if (this.reading || this.wanted === "nothing" || !this.visible()) {
      return;
    }
    if (this.wanted === "at_once") {
      this.begin();
      return;
    }
    const wait = this.lastBegun + this.interval - Date.now();
    if (wait <= 0) {
      this.begin();
      return;
    }
    this.timer ??= setTimeout(() => {
      this.timer = null;
      this.go();
    }, wait);
  }

  private begin(): void {
    this.forgetTheTimer();
    this.wanted = "nothing";
    this.reading = true;
    this.lastBegun = Date.now();
    const done = () => {
      this.reading = false;
      this.go();
    };
    // A reading that rejects all the same must not leave the reader waiting for it for good.
    this.read().then(done, done);
  }

  private forgetTheTimer(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }
}

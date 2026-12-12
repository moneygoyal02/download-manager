/**
 * Whether the page can be seen. The page's data asks the engine for nothing while it cannot
 * (docs/architecture.md, section 8.3, rule 4), so it is told here, and not by whoever happens to
 * know: the document tells it in the program (`bridge/pageVisibility.ts`), and a test sets it by
 * hand.
 */
export interface Visibility {
  isVisible(): boolean;

  /**
   * Calls `listener` whenever the page becomes visible or stops being so, with what it is from
   * then on. Returns a function that ends that.
   */
  onChange(listener: (visible: boolean) => void): () => void;
}

/** A visibility that is set by hand. */
export class ManualVisibility implements Visibility {
  private visible: boolean;
  private readonly listeners = new Set<(visible: boolean) => void>();

  constructor(visible = true) {
    this.visible = visible;
  }

  isVisible(): boolean {
    return this.visible;
  }

  onChange(listener: (visible: boolean) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  /** Makes the page visible or hidden. Saying what it already is tells nobody. */
  set(visible: boolean): void {
    if (visible === this.visible) {
      return;
    }
    this.visible = visible;
    for (const listener of [...this.listeners]) {
      listener(visible);
    }
  }
}

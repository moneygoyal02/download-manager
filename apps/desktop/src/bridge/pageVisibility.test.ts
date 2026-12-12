import { describe, expect, it, vi } from "vitest";

import { createPageVisibility } from "./pageVisibility";

/** What the visibility reads of a document, without a document. */
class Page extends EventTarget {
  visibilityState: DocumentVisibilityState = "visible";

  become(state: DocumentVisibilityState): void {
    this.visibilityState = state;
    this.dispatchEvent(new Event("visibilitychange"));
  }
}

describe("the visibility of the page", () => {
  it("is what the document says at the moment it is asked", () => {
    const page = new Page();
    const visibility = createPageVisibility(page);

    expect(visibility.isVisible()).toBe(true);
    page.visibilityState = "hidden";
    expect(visibility.isVisible()).toBe(false);
  });

  it("says when the page is hidden and when it is seen again, until it is told to stop", () => {
    const page = new Page();
    const visibility = createPageVisibility(page);
    const listener = vi.fn();
    const stop = visibility.onChange(listener);

    page.become("hidden");
    page.become("visible");
    expect(listener.mock.calls).toEqual([[false], [true]]);

    stop();
    page.become("hidden");
    expect(listener).toHaveBeenCalledTimes(2);
  });
});

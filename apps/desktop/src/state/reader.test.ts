import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { Reader, STALE_READ_INTERVAL_MS } from "./reader";

/** A reader whose readings are counted, and held back until the test lets them come back. */
function setup(options: { visible?: boolean; held?: boolean } = {}) {
  const state = { visible: options.visible ?? true, begun: 0, back: 0 };
  const waiting: (() => void)[] = [];
  const reader = new Reader({
    read: () => {
      state.begun += 1;
      return new Promise<void>((resolve) => {
        const comeBack = () => {
          state.back += 1;
          resolve();
        };
        if (options.held === true) {
          waiting.push(comeBack);
        } else {
          comeBack();
        }
      });
    },
    visible: () => state.visible,
  });
  const letBack = async () => {
    waiting.shift()?.();
    await vi.advanceTimersByTimeAsync(0);
  };
  return { reader, state, letBack };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("Reader", () => {
  it("reads at once what is asked for at once, each time", async () => {
    const { reader, state } = setup();

    reader.atOnce();
    await vi.advanceTimersByTimeAsync(0);
    reader.atOnce();
    await vi.advanceTimersByTimeAsync(0);

    expect(state.begun).toBe(2);
    expect(reader.isBusy()).toBe(false);
  });

  it("reads at once for the first word that something is stale, and no sooner than the interval for the next", async () => {
    const { reader, state } = setup();

    reader.stale();
    expect(state.begun).toBe(1);
    await vi.advanceTimersByTimeAsync(0);

    reader.stale();
    expect(state.begun).toBe(1);
    await vi.advanceTimersByTimeAsync(STALE_READ_INTERVAL_MS - 1);
    expect(state.begun).toBe(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(state.begun).toBe(2);
  });

  it("makes a bounded number of readings of a thousand words in a second", async () => {
    const { reader, state } = setup();

    for (let word = 0; word < 1000; word += 1) {
      reader.stale();
      await vi.advanceTimersByTimeAsync(1);
    }
    await vi.advanceTimersByTimeAsync(STALE_READ_INTERVAL_MS);

    // One at once, and then one for each half second in which something arrived.
    expect(state.begun).toBe(3);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("has one reading under way at a time, and reads what was asked for meanwhile when it is back", async () => {
    const { reader, state, letBack } = setup({ held: true });

    reader.atOnce();
    reader.atOnce();
    reader.stale();
    expect(state.begun).toBe(1);

    await letBack();
    expect(state.begun).toBe(2);
    // Nothing was asked for while the second was under way.
    await letBack();
    expect(state.begun).toBe(2);
    expect(reader.isBusy()).toBe(false);
  });

  it("does not make a reading that was only stale wait for more than the interval because another was under way", async () => {
    const { reader, state, letBack } = setup({ held: true });

    reader.atOnce();
    await vi.advanceTimersByTimeAsync(STALE_READ_INTERVAL_MS * 2);
    reader.stale();
    expect(state.begun).toBe(1);

    await letBack();

    // The interval since the reading before began is long over.
    expect(state.begun).toBe(2);
  });

  it("reads nothing while the page cannot be seen, and keeps no timer for it", async () => {
    const { reader, state } = setup({ visible: false });

    reader.atOnce();
    reader.stale();
    await vi.advanceTimersByTimeAsync(STALE_READ_INTERVAL_MS * 4);

    expect(state.begun).toBe(0);
    expect(vi.getTimerCount()).toBe(0);
    expect(reader.isBusy()).toBe(true);
  });

  it("reads once when the page is seen again and a reading is asked for, whatever was wanted meanwhile", async () => {
    const { reader, state } = setup({ visible: false });
    reader.stale();
    reader.atOnce();

    state.visible = true;
    reader.atOnce();
    await vi.advanceTimersByTimeAsync(STALE_READ_INTERVAL_MS * 2);

    expect(state.begun).toBe(1);
    expect(reader.isBusy()).toBe(false);
  });

  it("lets go of its timer when the page is hidden while a reading waits for its time", async () => {
    const { reader, state } = setup();
    reader.stale();
    await vi.advanceTimersByTimeAsync(0);
    reader.stale();
    expect(vi.getTimerCount()).toBe(1);

    state.visible = false;
    reader.hidden();
    expect(vi.getTimerCount()).toBe(0);
    await vi.advanceTimersByTimeAsync(STALE_READ_INTERVAL_MS * 2);
    expect(state.begun).toBe(1);

    state.visible = true;
    reader.atOnce();
    expect(state.begun).toBe(2);
  });

  it("has no timer when nothing arrived", async () => {
    const { reader, state } = setup();
    reader.atOnce();
    await vi.advanceTimersByTimeAsync(0);

    await vi.advanceTimersByTimeAsync(60_000);

    expect(state.begun).toBe(1);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("goes on after a reading that failed", async () => {
    let begun = 0;
    const reader = new Reader({
      read: () => {
        begun += 1;
        return begun === 1 ? Promise.reject(new Error("no answer")) : Promise.resolve();
      },
      visible: () => true,
    });

    reader.atOnce();
    await vi.advanceTimersByTimeAsync(0);
    expect(reader.isBusy()).toBe(false);
    reader.atOnce();
    await vi.advanceTimersByTimeAsync(0);

    expect(begun).toBe(2);
  });
});

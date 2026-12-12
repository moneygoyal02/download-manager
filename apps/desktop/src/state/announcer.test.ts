import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { Announcer, SAID_AFTER_MS, SAID_KEPT, type Said } from "./announcer";

/** What was said, without the numbers that tell one saying from the next. */
function said(announcer: Announcer): Record<string, unknown>[] {
  return announcer.said.getState().messages.map((message: Said) => {
    const copy: Record<string, unknown> = { ...message };
    delete copy.serial;
    return copy;
  });
}

describe("what the page says to a screen reader", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("says a text at once, and keeps the last few things it said", () => {
    const announcer = new Announcer();
    for (let number = 1; number <= SAID_KEPT + 2; number += 1) {
      announcer.say(`text ${String(number)}`);
    }

    const messages = announcer.said.getState().messages;
    expect(messages).toHaveLength(SAID_KEPT);
    expect(messages.at(-1)).toMatchObject({ kind: "text", text: `text ${String(SAID_KEPT + 2)}` });
    // Each saying has a number of its own, so that the same words said twice are two sayings.
    expect(new Set(messages.map((message) => message.serial)).size).toBe(SAID_KEPT);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("says the state a download has come to, half a second after it changed", () => {
    const announcer = new Announcer();
    announcer.stateChanged(1, "notes.txt", "completed");

    expect(said(announcer)).toEqual([]);
    vi.advanceTimersByTime(SAID_AFTER_MS - 1);
    expect(said(announcer)).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(said(announcer)).toEqual([{ kind: "state", name: "notes.txt", state: "completed" }]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("says of a download that passed through several states only the one it is in at the end", () => {
    const announcer = new Announcer();
    announcer.stateChanged(1, "notes.txt", "queued");
    announcer.stateChanged(1, "notes.txt", "connecting");
    announcer.stateChanged(1, "notes.txt", "downloading");
    vi.advanceTimersByTime(SAID_AFTER_MS);

    expect(said(announcer)).toEqual([{ kind: "state", name: "notes.txt", state: "downloading" }]);
  });

  it("says up to three downloads one by one, in the order in which they last changed", () => {
    const announcer = new Announcer();
    announcer.stateChanged(1, "a.bin", "paused");
    announcer.stateChanged(2, "b.bin", "paused");
    announcer.stateChanged(3, "c.bin", "paused");
    announcer.stateChanged(1, "a.bin", "stopped");
    vi.advanceTimersByTime(SAID_AFTER_MS);

    expect(said(announcer)).toEqual([
      { kind: "state", name: "b.bin", state: "paused" },
      { kind: "state", name: "c.bin", state: "paused" },
      { kind: "state", name: "a.bin", state: "stopped" },
    ]);
  });

  it("says how many changed and to what, where more than three did", () => {
    const announcer = new Announcer();
    for (let id = 1; id <= 1000; id += 1) {
      announcer.stateChanged(id, `file-${String(id)}.bin`, id <= 998 ? "paused" : "failed");
    }
    expect(vi.getTimerCount()).toBe(1);
    vi.advanceTimersByTime(SAID_AFTER_MS);

    expect(said(announcer)).toEqual([
      {
        kind: "states",
        count: 1000,
        byState: [
          ["paused", 998],
          ["failed", 2],
        ],
      },
    ]);
  });

  it("gathers anew after it has spoken", () => {
    const announcer = new Announcer();
    announcer.stateChanged(1, "a.bin", "paused");
    vi.advanceTimersByTime(SAID_AFTER_MS);
    announcer.stateChanged(1, "a.bin", "queued");
    vi.advanceTimersByTime(SAID_AFTER_MS);

    expect(said(announcer)).toEqual([
      { kind: "state", name: "a.bin", state: "paused" },
      { kind: "state", name: "a.bin", state: "queued" },
    ]);
  });

  it("lets go of what waits to be said, and of its timer, when it is told to forget", () => {
    const announcer = new Announcer();
    announcer.stateChanged(1, "a.bin", "paused");
    announcer.forget();

    expect(vi.getTimerCount()).toBe(0);
    vi.advanceTimersByTime(SAID_AFTER_MS * 4);
    expect(said(announcer)).toEqual([]);
  });
});

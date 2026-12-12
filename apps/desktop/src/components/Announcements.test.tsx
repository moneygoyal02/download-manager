import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { Announcer, SAID_AFTER_MS } from "../state/announcer";
import { Announcements } from "./Announcements";

describe("what the page says to a screen reader", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  function sayings(): (string | null)[] {
    return [...screen.getByRole("log", { name: "What happened" }).children].map(
      (saying) => saying.textContent,
    );
  }

  it("is a log that is read out as it grows, and is not drawn", () => {
    const announcer = new Announcer();
    render(<Announcements announcer={announcer} />);

    const log = screen.getByRole("log", { name: "What happened" });
    expect(log).toHaveClass("sr-only");
    expect(sayings()).toEqual([]);

    act(() => {
      announcer.say("Pause: done for 3 downloads.");
    });
    expect(sayings()).toEqual(["Pause: done for 3 downloads."]);
  });

  it("says the state a download has come to in the words the list shows for it", () => {
    const announcer = new Announcer();
    render(<Announcements announcer={announcer} />);

    act(() => {
      announcer.stateChanged(1, "ubuntu-mini.iso", "downloading");
      announcer.stateChanged(2, "notes.txt", "needs_attention");
      vi.advanceTimersByTime(SAID_AFTER_MS);
    });

    expect(sayings()).toEqual(["ubuntu-mini.iso: Fetching", "notes.txt: Waits for you"]);
  });

  it("says how many downloads changed and to what, where they are many", () => {
    const announcer = new Announcer();
    render(<Announcements announcer={announcer} />);

    act(() => {
      for (let id = 1; id <= 1200; id += 1) {
        announcer.stateChanged(id, `file-${String(id)}.bin`, id <= 1198 ? "paused" : "failed");
      }
      vi.advanceTimersByTime(SAID_AFTER_MS);
    });

    expect(sayings()).toEqual(["1,200 downloads changed their state: 1,198 Paused, 2 Failed"]);
  });

  it("says the same words twice when they are said twice", () => {
    const announcer = new Announcer();
    render(<Announcements announcer={announcer} />);

    act(() => {
      announcer.say("Copied 1 address to the clipboard.");
      announcer.say("Copied 1 address to the clipboard.");
    });

    expect(sayings()).toEqual([
      "Copied 1 address to the clipboard.",
      "Copied 1 address to the clipboard.",
    ]);
  });
});

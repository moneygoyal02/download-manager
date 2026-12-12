import type { DownloadCounts } from "@dlm/protocol";
import { describe, expect, it } from "vitest";

import { EVERY_STATE } from "../test/fakeEngine";
import { countOf, GROUP_STATES, GROUPS, isAtWork } from "./groups";

const counts: DownloadCounts = {
  all: 100000,
  queued: 508,
  connecting: 54,
  downloading: 3,
  waiting_retry: 2,
  needs_attention: 7,
  paused: 1900,
  stopped: 31,
  verifying: 1,
  processing: 0,
  completed: 95018,
  failed: 2476,
};

describe("the groups beside the list", () => {
  it("put every state of the vocabulary into one group, and into no second one", () => {
    const grouped = GROUPS.flatMap((group) => GROUP_STATES[group] ?? []);

    expect([...grouped].sort()).toEqual([...EVERY_STATE].sort());
  });

  it("count what the engine counted: the groups add up to all", () => {
    const sum = GROUPS.filter((group) => group !== "all")
      .map((group) => countOf(group, counts))
      .reduce((total, count) => total + count, 0);

    expect(sum).toBe(counts.all);
    expect(countOf("all", counts)).toBe(100000);
    expect(countOf("at_work", counts)).toBe(60);
    expect(countOf("waiting", counts)).toBe(508);
    expect(countOf("paused", counts)).toBe(1931);
    expect(countOf("waits_for_you", counts)).toBe(7);
    expect(countOf("failed", counts)).toBe(2476);
    expect(countOf("completed", counts)).toBe(95018);
  });

  it("call a download at work in the states in which its numbers change", () => {
    const atWork = EVERY_STATE.filter(isAtWork);

    expect(atWork).toEqual([
      "connecting",
      "downloading",
      "waiting_retry",
      "verifying",
      "processing",
    ]);
  });

  it("ask for every state by naming none, which is how a list of all is asked for", () => {
    expect(GROUP_STATES.all).toBeNull();
  });
});

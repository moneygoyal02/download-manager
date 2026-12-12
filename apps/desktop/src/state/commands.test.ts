import type { DownloadState } from "@dlm/protocol";
import { describe, expect, it } from "vitest";

import { EVERY_STATE } from "../test/fakeEngine";
import { doesSomething, statesFor, STATE_COMMANDS, type StateCommand } from "./commands";

/**
 * The table of docs/api.md, section 1.9, written out: for each state, the commands that do
 * something to a download in it. Everything else does nothing or is refused.
 */
const TABLE: { readonly [S in DownloadState]: readonly StateCommand[] } = {
  connecting: ["pause", "stop"],
  downloading: ["pause", "stop"],
  waiting_retry: ["pause", "stop"],
  verifying: ["pause", "stop"],
  queued: ["pause", "stop"],
  paused: ["start", "resume", "stop"],
  stopped: ["start"],
  failed: ["start"],
  needs_attention: ["start"],
  completed: [],
  // No download enters this state yet, and the table has no row for it.
  processing: [],
};

describe("what a command does to a download", () => {
  it("is something in the states the table of the protocol names, and nothing in the others", () => {
    for (const state of EVERY_STATE) {
      const row =
        state === "needs_attention" ? { state, attention: "disk_full" as const } : { state };
      const does = STATE_COMMANDS.filter((command) => doesSomething(command, row));
      expect(does, state).toEqual(
        STATE_COMMANDS.filter((command) => TABLE[state].includes(command)),
      );
    }
  });

  it("starts a download that waits for the user only where trying again is an answer", () => {
    for (const attention of ["url_expired", "disk_full", "proxy_setting"] as const) {
      expect(doesSomething("start", { state: "needs_attention", attention })).toBe(true);
    }
    for (const attention of [
      "credentials",
      "file_exists",
      "source_changed",
      "private_target",
      "cannot_continue",
      "digest_mismatch",
    ] as const) {
      expect(doesSomething("start", { state: "needs_attention", attention })).toBe(false);
    }
    // A row that does not say what its download waits for is not offered to be started.
    expect(doesSomething("start", { state: "needs_attention" })).toBe(false);
  });

  it("removes a download in any state", () => {
    for (const state of EVERY_STATE) {
      expect(doesSomething("remove", { state })).toBe(true);
    }
  });
});

describe("the states a command for everything is asked for", () => {
  it("are the states of the group in which the command does something", () => {
    expect(statesFor("pause", "all")).toEqual([
      "connecting",
      "downloading",
      "waiting_retry",
      "verifying",
      "queued",
    ]);
    expect(statesFor("pause", "at_work")).toEqual([
      "connecting",
      "downloading",
      "waiting_retry",
      "verifying",
    ]);
    expect(statesFor("resume", "paused")).toEqual(["paused"]);
    expect(statesFor("start", "paused")).toEqual(["paused", "stopped"]);
    expect(statesFor("stop", "waiting")).toEqual(["queued"]);
  });

  it("are none where the group holds no download the command does something to", () => {
    expect(statesFor("pause", "completed")).toEqual([]);
    expect(statesFor("resume", "failed")).toEqual([]);
    expect(statesFor("start", "at_work")).toEqual([]);
  });

  it("are every state of the group for a removal, and every state there is for all", () => {
    expect(statesFor("remove", "all")).toBeNull();
    expect(statesFor("remove", "completed")).toEqual(["completed"]);
    expect(statesFor("remove", "paused")).toEqual(["paused", "stopped"]);
  });
});

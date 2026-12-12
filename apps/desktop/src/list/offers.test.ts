import type { DownloadCounts, DownloadState, DownloadSummary, ErrorCode } from "@dlm/protocol";
import { describe, expect, it } from "vitest";

import type { Outcome } from "../state/commandRunner";
import type { Targets } from "../state/selectionStore";
import { ACTIONS, noticeOf, offerOf, offersOf, saidOf, type Circumstances } from "./offers";

function row(
  id: number,
  state: DownloadState,
  given: Partial<DownloadSummary> = {},
): DownloadSummary {
  return {
    id,
    url: `address-${String(id)}`,
    file_name: `file-${String(id)}.bin`,
    folder: "D:/Downloads",
    state,
    downloaded_size: 0,
    priority: "normal",
    range_support: "unknown",
    integrity: "pending",
    added_at: 1_796_124_000_000 + id,
    ...given,
  };
}

function counts(given: Partial<DownloadCounts>): DownloadCounts {
  return {
    all: 0,
    queued: 0,
    connecting: 0,
    downloading: 0,
    waiting_retry: 0,
    needs_attention: 0,
    paused: 0,
    stopped: 0,
    verifying: 0,
    processing: 0,
    completed: 0,
    failed: 0,
    ...given,
  };
}

function given(targets: Targets, more: Partial<Circumstances> = {}): Circumstances {
  return {
    targets,
    busy: false,
    counts: counts({ all: 10, paused: 4, completed: 6 }),
    listed: { group: "all", text: "" },
    matching: 10,
    ...more,
  };
}

function some(...rows: DownloadSummary[]): Targets {
  return { kind: "some", rows, byTheKeys: false };
}

/** The commands that are offered, in the order of the toolbar. */
function offered(circumstances: Circumstances): string[] {
  const offers = offersOf(circumstances);
  return ACTIONS.filter((action) => offers[action].offered);
}

describe("what the list offers to do", () => {
  it("offers nothing for a download while none is selected and the keys are on none, and says so", () => {
    const circumstances = given({ kind: "none" });

    expect(offered(circumstances)).toEqual(["clear_completed"]);
    expect(offerOf("pause", circumstances).why).toBe(
      "No download is selected, and the keys are on none.",
    );
  });

  it("offers for one download what its state allows, and says why it does not offer the rest", () => {
    expect(offered(given(some(row(1, "downloading"))))).toEqual([
      "pause",
      "stop",
      "remove",
      "copy",
      "clear_completed",
    ]);
    expect(offered(given(some(row(1, "paused"))))).toEqual([
      "start",
      "resume",
      "stop",
      "remove",
      "copy",
      "clear_completed",
    ]);
    expect(offered(given(some(row(1, "completed"))))).toEqual([
      "remove",
      "copy",
      "clear_completed",
    ]);

    expect(offerOf("pause", given(some(row(1, "completed")))).why).toBe(
      "Pause does nothing for a download that is complete.",
    );
    expect(offerOf("start", given(some(row(1, "queued")))).why).toBe(
      "Start does nothing for a download that waits for a place.",
    );
    // What was stopped or has failed is started: resuming is for what was paused.
    expect(offerOf("resume", given(some(row(1, "stopped")))).why).toBe(
      "Resume does nothing for a download that is stopped. Start begins it again.",
    );
    expect(offerOf("resume", given(some(row(1, "failed")))).why).toBe(
      "Resume does nothing for a download that has failed. Start begins it again.",
    );
  });

  it("offers to start a download that waits for the user only where trying again is an answer", () => {
    const waits = (attention: DownloadSummary["attention"]) =>
      given(some(row(1, "needs_attention", attention === undefined ? {} : { attention })));

    expect(offerOf("start", waits("disk_full")).offered).toBe(true);
    expect(offerOf("start", waits("file_exists"))).toEqual({
      offered: false,
      why: "Start does nothing for a download that waits for you.",
    });
  });

  it("offers a command for several downloads when it does something for one of them", () => {
    const mixed = given(some(row(1, "completed"), row(2, "downloading"), row(3, "failed")));

    expect(offered(mixed)).toEqual(["start", "pause", "stop", "remove", "copy", "clear_completed"]);
    expect(offerOf("resume", mixed).why).toBe(
      "Resume does nothing for any of the 3 selected downloads.",
    );
  });

  it("offers for everything that is listed what the counts of the group allow", () => {
    const everything = given({ kind: "everything" });

    // Four are paused and six complete: nothing is at work, and nothing waits.
    expect(offered(everything)).toEqual(["start", "resume", "stop", "remove", "clear_completed"]);
    expect(offerOf("pause", everything).why).toBe(
      "Pause does nothing for any download that is listed here.",
    );
    expect(offerOf("copy", everything).why).toMatch(/not copied at once/);

    const ofTheCompleted = given(
      { kind: "everything" },
      { listed: { group: "completed", text: "" } },
    );
    expect(offered(ofTheCompleted)).toEqual(["remove", "clear_completed"]);
  });

  it("offers every command for everything a search found: the engine has not counted its states", () => {
    const found = given({ kind: "everything" }, { listed: { group: "all", text: "holiday" } });

    expect(offered(found)).toEqual([
      "start",
      "pause",
      "resume",
      "stop",
      "remove",
      "clear_completed",
    ]);
  });

  it("offers nothing for everything of a list that holds nothing", () => {
    const empty = given({ kind: "everything" }, { matching: 0 });

    expect(offered(empty)).toEqual(["clear_completed"]);
    expect(offerOf("remove", empty).why).toBe("No download is listed here.");
  });

  it("offers to clear the completed downloads while there are some, or the engine has not counted", () => {
    expect(offerOf("clear_completed", given({ kind: "none" })).offered).toBe(true);
    expect(offerOf("clear_completed", given({ kind: "none" }, { counts: null })).offered).toBe(
      true,
    );
    expect(
      offerOf(
        "clear_completed",
        given({ kind: "none" }, { counts: counts({ all: 3, paused: 3 }) }),
      ),
    ).toEqual({ offered: false, why: "No download is complete." });
  });

  it("offers nothing while a command is being carried out", () => {
    const busy = given(some(row(1, "paused")), { busy: true });

    expect(offered(busy)).toEqual([]);
    expect(offerOf("start", busy).why).toBe("The last command is still being carried out.");
  });
});

function outcome(given: Partial<Outcome>): Outcome {
  return { command: "pause", accepted: 0, refused: 0, reasons: [], failure: null, ...given };
}

function refusal(id: number, code: ErrorCode, message: string): Outcome["reasons"][number] {
  return { id, error: { code, message, retryable: false } };
}

describe("what is said of a command", () => {
  const rows = new Map([
    [1, row(1, "completed")],
    [2, row(2, "completed")],
    [3, row(3, "failed")],
  ]);
  const rowOf = (id: number) => rows.get(id);

  it("is nothing to show where the command did all it was asked, and a few words to hear", () => {
    const done = outcome({ accepted: 3 });

    expect(noticeOf(done, rowOf)).toBeNull();
    expect(saidOf(done)).toBe("Pause: done for 3 downloads.");
    expect(saidOf(outcome({ command: "remove", accepted: 1 }))).toBe(
      "Remove: done for 1 download.",
    );
  });

  it("names the downloads a command left alone, by how they are, with the names the page knows", () => {
    const left = outcome({
      accepted: 1,
      refused: 3,
      reasons: [
        refusal(1, "conflict", "download 1 is complete"),
        refusal(2, "conflict", "download 2 is complete"),
        refusal(3, "conflict", "download 3 has failed"),
      ],
    });

    expect(noticeOf(left, rowOf)).toEqual({
      heading: "Pause did nothing for 3 of 4 downloads:",
      lines: ["2 downloads: each is complete", "file-3.bin has failed"],
    });
    expect(saidOf(left)).toBe("Pause: done for 1 download, nothing done for 3 downloads.");
  });

  it("shows the engine's own words where the page does not know the download, or the reason is not its state", () => {
    const left = outcome({
      command: "remove",
      refused: 3,
      reasons: [
        refusal(
          1,
          "conflict",
          "the file of download 1 is not the one the download left; nothing is deleted",
        ),
        refusal(77, "not_found", "there is no download 77"),
        refusal(3, "not_found", "there is no download 3"),
      ],
    });

    expect(noticeOf(left, rowOf)).toEqual({
      heading: "Remove did nothing for 3 downloads:",
      lines: [
        "file-1.bin: the file of download 1 is not the one the download left; nothing is deleted",
        "there is no download 77",
        "file-3.bin is no longer on record",
      ],
    });
  });

  it("counts the downloads it does not name", () => {
    const reasons = Array.from({ length: 20 }, (_, index) =>
      refusal(100 + index, "conflict", `download ${String(100 + index)} waits for an answer`),
    );
    const left = outcome({ command: "start", accepted: 100, refused: 600, reasons });

    const notice = noticeOf(left, rowOf);
    expect(notice?.heading).toBe("Start did nothing for 600 of 700 downloads:");
    expect(notice?.lines).toHaveLength(6);
    expect(notice?.lines[0]).toBe("download 100 waits for an answer");
    expect(notice?.lines.at(-1)).toBe("and 595 downloads more");
  });

  it("says why a command could not be carried out, and how far it came", () => {
    expect(noticeOf(outcome({ failure: "the engine has ended" }), rowOf)).toEqual({
      heading: "Pause could not be carried out. the engine has ended",
      lines: [],
    });
    const onTheWay = outcome({
      command: "stop",
      accepted: 500,
      refused: 1,
      reasons: [refusal(3, "conflict", "download 3 has failed")],
      failure: "internal error (reference 000042)",
    });
    expect(noticeOf(onTheWay, rowOf)).toEqual({
      heading:
        "Stop was done for 500 downloads and then could not be carried on. internal error (reference 000042)",
      lines: ["Stop did nothing for 1 of 501 downloads:", "file-3.bin has failed"],
    });
    expect(saidOf(onTheWay)).toBe(
      "Stop was done for 500 downloads and then could not be carried on. internal error (reference 000042)",
    );
  });
});

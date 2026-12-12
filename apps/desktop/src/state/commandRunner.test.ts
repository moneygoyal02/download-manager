import { LIMITS, type DownloadState } from "@dlm/protocol";
import { describe, expect, it } from "vitest";

import { EngineConnection } from "../bridge/engine";
import { FakeEngine } from "../test/fakeEngine";
import { CommandRunner, REFUSALS_KEPT } from "./commandRunner";

function runnerOn(engine: FakeEngine): CommandRunner {
  return new CommandRunner(new EngineConnection(engine, { name: "test", version: "1" }));
}

/** The requests of one method, as the engine received them. */
function requestsOf(engine: FakeEngine, method: string): Record<string, unknown>[] {
  return engine.requests
    .filter((request) => request.method === method)
    .map((request) => request.params as Record<string, unknown>);
}

function statesOf(engine: FakeEngine, ids: number[]): (DownloadState | undefined)[] {
  return ids.map((id) => engine.row(id)?.state);
}

describe("a command for downloads that are named", () => {
  it("is one request, and says what the engine took it for and what it refused, with the reasons", async () => {
    const engine = new FakeEngine();
    engine.seed(3, (index) => ({
      state: (["downloading", "completed", "queued"] as const)[index] ?? "queued",
    }));
    const runner = runnerOn(engine);

    const outcome = await runner.forThese("pause", [1, 2, 3, 99]);

    expect(requestsOf(engine, "downloads.pause")).toEqual([{ ids: [1, 2, 3, 99] }]);
    expect(outcome).toEqual({
      command: "pause",
      accepted: 2,
      refused: 2,
      reasons: [
        { id: 2, error: { code: "conflict", message: "download 2 is complete", retryable: false } },
        {
          id: 99,
          error: { code: "not_found", message: "there is no download 99", retryable: false },
        },
      ],
      failure: null,
    });
    expect(statesOf(engine, [1, 2, 3])).toEqual(["paused", "completed", "paused"]);
    expect(runner.state.getState()).toEqual({ busy: null, last: outcome });
  });

  it("names a thousand downloads in a request at the most", async () => {
    const engine = new FakeEngine();
    engine.seed(2500, () => ({ state: "paused" }));
    const runner = runnerOn(engine);
    const ids = Array.from({ length: 2500 }, (_, index) => index + 1);

    const outcome = await runner.forThese("resume", ids);

    expect(
      requestsOf(engine, "downloads.resume").map((params) => (params.ids as number[]).length),
    ).toEqual([LIMITS.many, LIMITS.many, 500]);
    expect(outcome).toMatchObject({ accepted: 2500, refused: 0, failure: null });
  });

  it("keeps the first refusals with their reasons, and counts the others", async () => {
    const engine = new FakeEngine();
    engine.seed(60, () => ({ state: "completed" }));
    const runner = runnerOn(engine);

    const outcome = await runner.forThese(
      "start",
      Array.from({ length: 60 }, (_, index) => index + 1),
    );

    expect(outcome?.refused).toBe(60);
    expect(outcome?.reasons).toHaveLength(REFUSALS_KEPT);
    expect(outcome?.reasons[0]?.id).toBe(1);
  });

  it("carries out one command at a time: a second is answered with nothing, and nothing is sent for it", async () => {
    const engine = new FakeEngine();
    engine.seed(2, () => ({ state: "paused" }));
    const runner = runnerOn(engine);
    const held = engine.hold("downloads.resume");

    const first = runner.forThese("resume", [1]);
    await expect.poll(() => held.waiting()).toBe(1);
    expect(runner.state.getState().busy).toBe("resume");

    expect(await runner.forThese("stop", [2])).toBeNull();
    expect(engine.count("downloads.stop")).toBe(0);

    held.end();
    expect(await first).toMatchObject({ command: "resume", accepted: 1 });
    expect(runner.state.getState().busy).toBeNull();
  });

  it("says why a command was not carried out to its end, with what was done until then", async () => {
    const engine = new FakeEngine();
    engine.seed(1500, () => ({ state: "paused" }));
    const runner = runnerOn(engine);
    const ids = Array.from({ length: 1500 }, (_, index) => index + 1);
    // The second request is refused as a whole.
    const held = engine.hold("downloads.stop");
    const outcome = runner.forThese("stop", ids);
    await expect.poll(() => held.waiting()).toBe(1);
    engine.failNext("downloads.stop", "engine_unavailable", "the engine has ended");
    held.end();

    expect(await outcome).toEqual({
      command: "stop",
      accepted: 1000,
      refused: 0,
      reasons: [],
      failure: "the engine has ended",
    });
    expect(runner.state.getState().busy).toBeNull();
  });

  it("forgets what became of the last command when whoever was shown it has seen it", async () => {
    const engine = new FakeEngine();
    engine.seed(1, () => ({ state: "completed" }));
    const runner = runnerOn(engine);
    await runner.forThese("pause", [1]);
    expect(runner.state.getState().last).not.toBeNull();

    runner.dismiss();
    expect(runner.state.getState().last).toBeNull();
  });
});

describe("a removal of downloads that are named", () => {
  it("says whether the files go, either way, and deletes none without the word for it", async () => {
    const engine = new FakeEngine();
    engine.seed(4, (index) => ({ state: index < 2 ? "completed" : "paused" }));
    const runner = runnerOn(engine);

    expect(await runner.removeThese([1, 3], false)).toMatchObject({
      command: "remove",
      accepted: 2,
    });
    expect(requestsOf(engine, "downloads.remove")).toEqual([{ ids: [1, 3], delete_file: false }]);
    expect(engine.deletedFiles).toEqual([]);
    expect(statesOf(engine, [1, 3])).toEqual([undefined, undefined]);

    expect(await runner.removeThese([2, 4], true)).toMatchObject({ accepted: 2 });
    expect(requestsOf(engine, "downloads.remove").at(-1)).toEqual({
      ids: [2, 4],
      delete_file: true,
    });
    // Only a completed download has a file of its own to delete.
    expect(engine.deletedFiles).toEqual([2]);
  });

  it("leaves a download on record whose file is no longer the one it left, and says why", async () => {
    const engine = new FakeEngine();
    engine.seed(2, () => ({ state: "completed" }));
    engine.filesOfOthers.add(2);
    const runner = runnerOn(engine);

    const outcome = await runner.removeThese([1, 2], true);

    expect(outcome).toMatchObject({ accepted: 1, refused: 1 });
    expect(outcome?.reasons[0]).toMatchObject({ id: 2, error: { code: "conflict" } });
    expect(statesOf(engine, [1, 2])).toEqual([undefined, "completed"]);
    expect(engine.deletedFiles).toEqual([1]);
  });
});

describe("a command for everything a part of the list holds", () => {
  it("says first how many downloads it would be asked for, without reading a row", async () => {
    const engine = new FakeEngine();
    engine.seed(30, (index) => ({
      state: index < 12 ? "paused" : index < 20 ? "queued" : "completed",
    }));
    const runner = runnerOn(engine);

    expect(await runner.count("resume", { group: "all", text: "" })).toBe(12);
    expect(requestsOf(engine, "downloads.list").at(-1)).toEqual({ states: ["paused"], length: 0 });
    expect(await runner.count("pause", { group: "all", text: "" })).toBe(8);
    expect(await runner.count("remove", { group: "all", text: "" })).toBe(30);
    expect(requestsOf(engine, "downloads.list").at(-1)).toEqual({ length: 0 });
    // The complete ones are the last ten, and nine of them have this text in their addresses.
    expect(await runner.count("remove", { group: "completed", text: "file-2" })).toBe(9);
    expect(requestsOf(engine, "downloads.list").at(-1)).toEqual({
      states: ["completed"],
      text: "file-2",
      length: 0,
    });
    expect(await runner.countCompleted({ group: "all", text: "" })).toBe(10);
    expect(await runner.countCompleted({ group: "paused", text: "" })).toBe(0);
  });

  it("asks nothing where the group holds no state the command does something in", async () => {
    const engine = new FakeEngine();
    engine.seed(5, () => ({ state: "completed" }));
    const runner = runnerOn(engine);

    expect(await runner.count("pause", { group: "completed", text: "" })).toBe(0);
    expect(await runner.forEverything("pause", { group: "completed", text: "" })).toMatchObject({
      accepted: 0,
      refused: 0,
      failure: null,
    });
    expect(engine.count("downloads.list")).toBe(0);
    expect(engine.count("downloads.pause")).toBe(0);
  });

  it("walks the part in portions of one window, the oldest first, and tells each download once", async () => {
    const engine = new FakeEngine();
    engine.seed(1300, (index) => ({ state: index % 13 === 0 ? "completed" : "paused" }));
    const runner = runnerOn(engine);

    const outcome = await runner.forEverything("resume", { group: "all", text: "" });

    expect(outcome).toMatchObject({ command: "resume", accepted: 1200, refused: 0, failure: null });
    const told = requestsOf(engine, "downloads.resume").flatMap((params) => params.ids as number[]);
    expect(told).toHaveLength(1200);
    expect(new Set(told).size).toBe(1200);
    // Each portion is a window of the list, asked for in the order of adding.
    expect(
      requestsOf(engine, "downloads.resume").map((params) => (params.ids as number[]).length),
    ).toEqual([500, 500, 200]);
    expect(requestsOf(engine, "downloads.list")[0]).toEqual({
      states: ["paused"],
      sort: "added",
      order: "ascending",
      offset: 0,
      length: LIMITS.listWindow,
    });
    expect(told[0]).toBe(2);
    // Every paused download waits for a place now, and the complete ones are as they were.
    expect(engine.row(2)?.state).toBe("queued");
    expect(engine.row(1300)?.state).toBe("queued");
    expect(engine.row(1)?.state).toBe("completed");
  });

  it("tells a download that comes to rest later once, and goes on behind those it has told", async () => {
    const engine = new FakeEngine();
    // Three downloads at work, the oldest of all, and 700 that wait for a place.
    engine.seed(703, (index) => ({ state: index < 3 ? "downloading" : "queued" }));
    engine.restsLater = true;
    const runner = runnerOn(engine);

    const outcome = await runner.forEverything("pause", { group: "all", text: "" });

    expect(outcome).toMatchObject({ accepted: 703, refused: 0, failure: null });
    const told = requestsOf(engine, "downloads.pause").flatMap((params) => params.ids as number[]);
    expect(told).toHaveLength(703);
    expect(new Set(told).size).toBe(703);
    // The three at work were told and are still at work: nothing waits to be asked again.
    expect(statesOf(engine, [1, 2, 3])).toEqual(["downloading", "downloading", "downloading"]);
    engine.comeToRest();
    expect(statesOf(engine, [1, 2, 3, 4, 703])).toEqual([
      "paused",
      "paused",
      "paused",
      "paused",
      "paused",
    ]);
  });

  it("is asked for the downloads of the group that hold the text, and for no others", async () => {
    const engine = new FakeEngine();
    engine.seed(40, (index) => ({
      file_name: index < 10 ? `holiday-${String(index)}.jpg` : `report-${String(index)}.pdf`,
      state: index % 2 === 0 ? "paused" : "stopped",
    }));
    const runner = runnerOn(engine);

    const outcome = await runner.forEverything("start", { group: "paused", text: "holiday" });

    expect(outcome).toMatchObject({ accepted: 10, refused: 0 });
    expect(requestsOf(engine, "downloads.list")[0]).toMatchObject({
      states: ["paused", "stopped"],
      text: "holiday",
    });
    expect(statesOf(engine, [1, 10, 11])).toEqual(["queued", "queued", "paused"]);
  });

  it("goes on behind the downloads the engine refused, which stay where they are", async () => {
    const engine = new FakeEngine();
    // 600 that wait for an answer no start gives, the oldest, and 100 that have failed.
    engine.seed(700, (index) =>
      index < 600 ? { state: "needs_attention", attention: "file_exists" } : { state: "failed" },
    );
    const runner = runnerOn(engine);

    const outcome = await runner.forEverything("start", { group: "all", text: "" });

    expect(outcome).toMatchObject({ accepted: 100, refused: 600, failure: null });
    expect(outcome?.reasons).toHaveLength(REFUSALS_KEPT);
    expect(outcome?.reasons[0]?.error.message).toBe("download 1 waits for an answer");
    const told = requestsOf(engine, "downloads.start").flatMap((params) => params.ids as number[]);
    expect(new Set(told).size).toBe(told.length);
    expect(told).toHaveLength(700);
  });

  it("removes everything of a part with the word about the files it was given, in every request", async () => {
    const engine = new FakeEngine();
    engine.seed(1100, (index) => ({ state: index < 600 ? "completed" : "paused" }));
    const runner = runnerOn(engine);

    const kept = await runner.removeEverything({ group: "completed", text: "" }, false);

    expect(kept).toMatchObject({ command: "remove", accepted: 600, refused: 0 });
    expect(requestsOf(engine, "downloads.remove").map((params) => params.delete_file)).toEqual([
      false,
      false,
    ]);
    expect(engine.deletedFiles).toEqual([]);
    expect(engine.row(1)).toBeUndefined();
    expect(engine.row(601)?.state).toBe("paused");

    engine.seed(3, () => ({ state: "completed" }));
    const deleted = await runner.removeEverything({ group: "all", text: "" }, true);

    expect(deleted).toMatchObject({ accepted: 503 });
    expect(
      requestsOf(engine, "downloads.remove")
        .slice(2)
        .every((params) => params.delete_file === true),
    ).toBe(true);
    expect(engine.deletedFiles).toHaveLength(3);
  });

  it("stops where the engine fails, and says how far it came", async () => {
    const engine = new FakeEngine();
    engine.seed(900, () => ({ state: "paused" }));
    const runner = runnerOn(engine);
    // The first portion is told; the list cannot be read for the second.
    const held = engine.hold("downloads.stop");
    const outcome = runner.forEverything("stop", { group: "all", text: "" });
    await expect.poll(() => held.waiting()).toBe(1);
    engine.failNext("downloads.list", "internal", "internal error (reference 000042)");
    held.end();

    expect(await outcome).toMatchObject({
      accepted: 500,
      failure: "internal error (reference 000042)",
    });
  });
});

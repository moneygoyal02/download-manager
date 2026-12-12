import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { EngineConnection } from "../bridge/engine";
import { FakeEngine } from "../test/fakeEngine";
import { settle } from "../test/settle";
import { SAID_AFTER_MS } from "./announcer";
import { DownloadsData } from "./downloadsData";
import { STALE_READ_INTERVAL_MS } from "./reader";
import { ManualVisibility } from "./visibility";

function setup(options: { visible?: boolean } = {}) {
  const engine = new FakeEngine();
  const connection = new EngineConnection(engine, { name: "test", version: "1" });
  const visibility = new ManualVisibility(options.visible ?? true);
  const data = new DownloadsData(connection, visibility);
  const asked = (method: string) => engine.count(method);
  return { engine, connection, visibility, data, asked };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("the page's data about the downloads", () => {
  it("follows the downloads and their numbers first, and reads the list and the counts then", async () => {
    const { engine, data } = setup();
    engine.seed(3, () => ({ state: "completed" }));

    await data.start();
    await settle();

    const methods = engine.requests.map((request) => request.method);
    expect(methods.slice(0, 2)).toEqual(["engine.hello", "events.subscribe"]);
    expect(methods.slice(2).sort()).toEqual(["downloads.counts", "downloads.list"]);
    expect(engine.following()).toEqual(["downloads", "progress"]);
    expect(data.list.window.getState()).toMatchObject({ phase: "ready", matching: 3 });
    expect(data.counts.state.getState().counts).toMatchObject({ all: 3, completed: 3 });
  });

  it("does nothing more when it is started twice", async () => {
    const { engine, data } = setup();

    await Promise.all([data.start(), data.start()]);
    await settle();

    expect(engine.count("events.subscribe")).toBe(1);
    expect(engine.count("downloads.list")).toBe(1);
  });

  it("makes a bounded number of requests of a thousand events in a second", async () => {
    const { engine, data, asked } = setup();
    await data.start();
    // The first readings are a while ago when the downloads begin to pass.
    await vi.advanceTimersByTimeAsync(STALE_READ_INTERVAL_MS);
    const before = { list: asked("downloads.list"), counts: asked("downloads.counts") };
    const requests = engine.requests.length;

    // A thousand events in a second: five hundred small downloads are added, and each completes.
    for (let event = 0; event < 500; event += 1) {
      const added = engine.add({ state: "downloading" });
      await vi.advanceTimersByTimeAsync(1);
      engine.change(added.id, { state: "completed" });
      await vi.advanceTimersByTimeAsync(1);
    }
    expect(engine.sent).toHaveLength(1000);
    await vi.advanceTimersByTimeAsync(1000);

    // What arrived in a second is read at once, and then once for each half second.
    expect(asked("downloads.list") - before.list).toBe(3);
    expect(asked("downloads.counts") - before.counts).toBe(3);
    expect(engine.requests.length - requests).toBe(6);
    // And what is held in the end is what the engine holds.
    expect(data.list.window.getState().matching).toBe(500);
    expect(data.counts.state.getState().counts).toMatchObject({ all: 500, completed: 500 });
    expect(vi.getTimerCount()).toBe(0);
  });

  it("changes a row of the list at once when the engine says that it changed, without a request", async () => {
    const { engine, data } = setup();
    engine.seed(2, () => ({ state: "downloading" }));
    await data.start();
    await settle();
    const requests = engine.requests.length;

    engine.change(2, { file_name: "known-now.iso", total_size: 1_048_576 });
    await vi.advanceTimersByTimeAsync(2000);

    expect(data.list.rows.get(2)).toMatchObject({
      file_name: "known-now.iso",
      total_size: 1_048_576,
    });
    expect(engine.requests.length).toBe(requests);
  });

  it("takes the numbers of the downloads at work as they come", async () => {
    const { engine, data } = setup();
    await data.start();
    await settle();

    engine.progress([[17, 2048, 512, 2]]);

    expect(data.progress.numbers.get(17)).toEqual({
      bytesDone: 2048,
      bytesPerSecond: 512,
      connections: 2,
    });
    expect(data.progress.totals.getState().last?.bytesPerSecond).toBe(512);
  });

  it("asks for nothing and follows no numbers while the page cannot be seen", async () => {
    const { engine, visibility, data } = setup();
    engine.seed(2, () => ({ state: "downloading" }));
    await data.start();
    await settle();
    engine.progress([[1, 1024, 512, 1]]);
    expect(data.progress.numbers.size).toBe(1);

    visibility.set(false);
    await settle();

    // The engine was told to stop, in one request, and makes nothing more for this page.
    expect(engine.requests.at(-1)).toEqual({
      method: "events.unsubscribe",
      params: { topics: ["downloads", "progress"] },
    });
    expect(engine.following()).toEqual([]);
    // The numbers of a moment ago are forgotten: they are not those of the moment it is seen again.
    expect(data.progress.numbers.size).toBe(0);
    expect(data.progress.totals.getState().last).toBeNull();

    const requests = engine.requests.length;
    const sent = engine.sent.length;
    for (let second = 0; second < 60; second += 1) {
      engine.progress([[1, 2048 + second, 512, 1]]);
      engine.change(2, { state: second % 2 === 0 ? "paused" : "queued" });
      engine.add();
      await vi.advanceTimersByTimeAsync(1000);
    }

    expect(engine.requests.length).toBe(requests);
    expect(engine.sent.length).toBe(sent);
    expect(data.progress.numbers.size).toBe(0);
    expect(vi.getTimerCount()).toBe(0);

    // Not even the word that events were lost makes a page read that nobody can see. It reads
    // when it is seen again, as it does then in any case.
    engine.announceLost(12);
    await vi.advanceTimersByTimeAsync(5000);
    expect(engine.requests.length).toBe(requests);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("follows again and reads everything when the page is seen again", async () => {
    const { engine, visibility, data } = setup();
    engine.seed(2);
    await data.start();
    await settle();
    visibility.set(false);
    await settle();
    engine.seed(3);
    const requests = engine.requests.length;

    visibility.set(true);
    await settle();

    const since = engine.requests.slice(requests).map((request) => request.method);
    expect(since[0]).toBe("events.subscribe");
    expect(since.slice(1).sort()).toEqual(["downloads.counts", "downloads.list"]);
    expect(engine.following()).toEqual(["downloads", "progress"]);
    expect(data.list.window.getState().matching).toBe(5);
    expect(data.counts.state.getState().counts?.all).toBe(5);

    engine.progress([[1, 4096, 1024, 1]]);
    expect(data.progress.numbers.get(1)?.bytesDone).toBe(4096);
  });

  it("neither follows nor reads when it is started while the page cannot be seen", async () => {
    const { engine, visibility, data } = setup({ visible: false });
    engine.seed(2);

    await data.start();
    await vi.advanceTimersByTimeAsync(5000);

    expect(engine.following()).toEqual([]);
    expect(engine.count("downloads.list")).toBe(0);
    expect(engine.count("downloads.counts")).toBe(0);
    expect(data.list.window.getState().phase).toBe("loading");

    visibility.set(true);
    await settle();
    expect(data.list.window.getState()).toMatchObject({ phase: "ready", matching: 2 });
  });

  it("ends up following nothing when the page is hidden while the engine is still being told to send", async () => {
    const { engine, visibility, data } = setup();
    await data.start();
    await settle();
    visibility.set(false);
    await settle();
    const held = engine.hold("events.subscribe");

    visibility.set(true);
    await settle();
    visibility.set(false);
    held.end();
    await settle();

    expect(engine.following()).toEqual([]);
    engine.progress([[1, 1024, 512, 1]]);
    engine.add();
    expect(data.progress.numbers.size).toBe(0);
    expect(engine.sent).toEqual([]);
  });

  it("reads everything again when the engine says that events were lost", async () => {
    const { engine, data, asked } = setup();
    engine.seed(3, () => ({ state: "downloading" }));
    await data.start();
    await settle();
    engine.progress([[1, 1024, 512, 1]]);
    await vi.advanceTimersByTimeAsync(STALE_READ_INTERVAL_MS);
    const before = { list: asked("downloads.list"), counts: asked("downloads.counts") };
    // What happened while the page fell behind, and it was not told of.
    engine.quietly(() => {
      engine.change(1, { state: "completed" });
      engine.change(2, { state: "failed", error: "http_404" });
      engine.remove(3);
    });
    expect(data.list.rows.get(1)?.state).toBe("downloading");

    engine.announceLost(904);
    await settle();

    expect(asked("downloads.list") - before.list).toBe(1);
    expect(asked("downloads.counts") - before.counts).toBe(1);
    expect(data.list.window.getState()).toMatchObject({ matching: 2, order: [2, 1] });
    expect(data.list.rows.get(1)?.state).toBe("completed");
    expect(data.list.rows.get(2)?.state).toBe("failed");
    expect(data.counts.state.getState().counts).toMatchObject({ all: 2, completed: 1, failed: 1 });
    // The numbers that were missed cannot be told from those that arrived: none is kept.
    expect(data.progress.numbers.size).toBe(0);
  });

  it("holds lost events to the same bound as every other: a word a moment after a reading waits for its time", async () => {
    const { engine, data, asked } = setup();
    await data.start();
    await settle();
    const before = asked("downloads.list");

    for (let word = 0; word < 10; word += 1) {
      engine.announceLost(1);
      await vi.advanceTimersByTimeAsync(10);
    }
    await vi.advanceTimersByTimeAsync(1000);

    expect(asked("downloads.list") - before).toBeLessThanOrEqual(2);
  });

  it("drops the answer that arrives late for a list that was left, and shows the one that is looked at", async () => {
    const { engine, data } = setup();
    engine.seed(6, (index) => ({ state: index < 4 ? "completed" : "paused" }));
    await data.start();
    await settle();
    const held = engine.hold("downloads.list");

    data.list.setQuery({ group: "completed" });
    await settle();
    data.list.setQuery({ group: "paused" });
    await settle();
    // The answer for the completed downloads comes now, when the paused ones are looked at.
    held.release(1);
    await settle();
    expect(data.list.window.getState()).toMatchObject({
      query: { group: "paused" },
      phase: "loading",
      order: [],
    });

    held.end();
    await settle();
    expect(data.list.window.getState()).toMatchObject({
      phase: "ready",
      matching: 2,
      order: [6, 5],
    });
  });

  it("has no timer while nothing arrives", async () => {
    const { engine, data } = setup();
    engine.seed(100);
    await data.start();
    await settle();
    const requests = engine.requests.length;

    await vi.advanceTimersByTimeAsync(600_000);

    expect(vi.getTimerCount()).toBe(0);
    expect(engine.requests.length).toBe(requests);
  });

  it("says in the list why the engine cannot be followed, and follows when it can be", async () => {
    const { engine, visibility, data } = setup();
    engine.unreachable = true;

    await data.start();
    await settle();
    expect(data.list.window.getState()).toMatchObject({
      phase: "failed",
      failure: "the shell did not answer",
    });

    engine.unreachable = false;
    visibility.set(false);
    visibility.set(true);
    await settle();
    expect(engine.following()).toEqual(["downloads", "progress"]);
    expect(data.list.window.getState().phase).toBe("ready");
  });

  it("reads the list it was asked for before it was started, once, when it follows the engine", async () => {
    const { engine, data } = setup();
    engine.seed(3, (index) => ({ file_name: ["b.bin", "c.bin", "a.bin"][index] ?? "" }));

    // What the interface remembers of the sort is put to the list before anything is read.
    data.list.setQuery({ sort: "name", order: "ascending" });
    await settle();
    expect(engine.requests).toEqual([]);

    await data.start();
    await settle();

    const lists = engine.requests.filter((request) => request.method === "downloads.list");
    expect(lists).toHaveLength(1);
    expect(lists[0]?.params).toMatchObject({ sort: "name", order: "ascending" });
    expect(data.list.window.getState().order).toEqual([3, 1, 2]);
    // The engine was followed before the list was read.
    const methods = engine.requests.map((request) => request.method);
    expect(methods.indexOf("events.subscribe")).toBeLessThan(methods.indexOf("downloads.list"));
  });

  it("follows the engine when it is asked to try again after it could not", async () => {
    const { engine, data } = setup();
    engine.seed(2);
    engine.unreachable = true;
    await data.start();
    await settle();
    expect(data.list.window.getState().phase).toBe("failed");

    engine.unreachable = false;
    await data.tryAgain();
    await settle();

    expect(engine.following()).toEqual(["downloads", "progress"]);
    expect(data.list.window.getState()).toMatchObject({
      phase: "ready",
      matching: 2,
      failure: null,
    });
    expect(data.counts.state.getState().counts?.all).toBe(2);
  });

  it("reads the list and the counts again when it is asked to try again while it follows", async () => {
    const { engine, data, asked } = setup();
    await data.start();
    await settle();
    engine.failNext("downloads.list", "internal", "internal error (reference 000009)");
    data.list.readAgain();
    await settle();
    expect(data.list.window.getState().phase).toBe("failed");
    const before = {
      list: asked("downloads.list"),
      counts: asked("downloads.counts"),
      follow: asked("events.subscribe"),
    };

    await data.tryAgain();
    await settle();

    expect(asked("downloads.list") - before.list).toBe(1);
    expect(asked("downloads.counts") - before.counts).toBe(1);
    expect(asked("events.subscribe")).toBe(before.follow);
    expect(data.list.window.getState().phase).toBe("ready");
  });

  it("tries nothing while the page cannot be seen", async () => {
    const { engine, visibility, data } = setup();
    await data.start();
    await settle();
    visibility.set(false);
    await settle();
    const requests = engine.requests.length;

    await data.tryAgain();
    await vi.advanceTimersByTimeAsync(2000);

    expect(engine.requests.length).toBe(requests);
  });

  it("listens for nothing any more when it is stopped", async () => {
    const { engine, visibility, data } = setup();
    await data.start();
    await settle();

    data.stop();
    await settle();
    visibility.set(false);
    visibility.set(true);
    await settle();

    expect(engine.following()).toEqual([]);
    const requests = engine.requests.length;
    engine.announceLost(3);
    await vi.advanceTimersByTimeAsync(1000);
    expect(engine.requests.length).toBe(requests);
  });

  it("begins nothing when it is stopped before it had begun, and can be started again", async () => {
    const { engine, data } = setup();
    engine.seed(2);

    const starting = data.start();
    data.stop();
    await starting;
    await settle();

    expect(engine.following()).toEqual([]);
    expect(engine.count("downloads.list")).toBe(0);

    await data.start();
    await settle();
    expect(engine.following()).toEqual(["downloads", "progress"]);
    expect(data.list.window.getState()).toMatchObject({ phase: "ready", matching: 2 });
  });
});

describe("what is selected, in the page's data", () => {
  /** A page that follows an engine with five paused downloads, and has read them. */
  async function withFive() {
    const all = setup();
    all.engine.seed(5, (index) => ({
      file_name: `file-${String(index + 1)}.bin`,
      state: "paused",
    }));
    await all.data.start();
    await settle();
    const rowOf = (id: number) => {
      const row = all.data.list.rows.get(id);
      if (row === undefined) {
        throw new Error(`the list does not hold download ${String(id)}`);
      }
      return row;
    };
    const said = () => all.data.announcer.said.getState().messages.map((message) => message.kind);
    return { ...all, rowOf, said };
  }

  it("gives up the selection when another group or another text is asked for, and keeps it through another sort", async () => {
    const { data, rowOf } = await withFive();
    data.selection.these([rowOf(1), rowOf(2)]);

    data.list.setQuery({ sort: "name", order: "ascending" });
    await settle();
    expect([...data.selection.state.getState().rows.keys()]).toEqual([1, 2]);

    data.list.setQuery({ group: "paused" });
    await settle();
    expect(data.selection.state.getState().rows.size).toBe(0);

    data.selection.everything();
    data.list.setQuery({ text: "file-1" });
    await settle();
    expect(data.selection.state.getState().everything).toBe(false);
  });

  it("says the state a selected download has come to, half a second later, and nothing of the others", async () => {
    const { engine, data, rowOf } = await withFive();
    data.selection.only(rowOf(2));

    engine.change(2, { state: "queued" });
    engine.change(2, { state: "downloading" });
    engine.change(3, { state: "failed" });
    await settle();
    expect(data.announcer.said.getState().messages).toEqual([]);

    await vi.advanceTimersByTimeAsync(SAID_AFTER_MS);
    expect(data.announcer.said.getState().messages).toMatchObject([
      { kind: "state", name: "file-2.bin", state: "downloading" },
    ]);
    // The selection holds the row as it is now.
    expect(data.selection.state.getState().rows.get(2)?.state).toBe("downloading");
  });

  it("follows the download the keys are on in the same way", async () => {
    const { engine, data, rowOf } = await withFive();
    data.selection.setCursor(rowOf(4));

    engine.change(4, { state: "stopped" });
    await vi.advanceTimersByTimeAsync(SAID_AFTER_MS);

    expect(data.announcer.said.getState().messages).toMatchObject([
      { kind: "state", name: "file-4.bin", state: "stopped" },
    ]);
  });

  it("says nothing of a change that is no change of state", async () => {
    const { engine, data, rowOf, said } = await withFive();
    data.selection.only(rowOf(2));

    engine.change(2, { downloaded_size: 4096 });
    await vi.advanceTimersByTimeAsync(SAID_AFTER_MS * 2);

    expect(said()).toEqual([]);
  });

  it("lets go of a selected download that was taken off the record", async () => {
    const { engine, data, rowOf } = await withFive();
    data.selection.these([rowOf(1), rowOf(2)]);
    data.selection.setCursor(rowOf(2));

    engine.remove(2);
    await settle();

    expect([...data.selection.state.getState().rows.keys()]).toEqual([1]);
    expect(data.selection.state.getState().cursor).toBeNull();
  });

  it("takes what the list reads of a selected download when it could not be told of a change", async () => {
    const { engine, data, rowOf } = await withFive();
    data.selection.only(rowOf(3));

    // The engine dropped the events of these changes, and says so.
    engine.quietly(() => {
      engine.change(3, { state: "completed" });
    });
    engine.announceLost(1);
    await vi.advanceTimersByTimeAsync(STALE_READ_INTERVAL_MS);

    expect(data.selection.state.getState().rows.get(3)?.state).toBe("completed");
  });

  it("forgets what waited to be said when the page can no longer be seen", async () => {
    const { engine, visibility, data, rowOf, said } = await withFive();
    data.selection.only(rowOf(2));
    engine.change(2, { state: "queued" });
    await settle();

    visibility.set(false);
    await vi.advanceTimersByTimeAsync(SAID_AFTER_MS * 2);

    expect(said()).toEqual([]);
    // The selection is the user's, and stays.
    expect(data.selection.state.getState().rows.has(2)).toBe(true);
  });
});

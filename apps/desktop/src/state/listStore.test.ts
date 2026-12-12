import type { DownloadSummary } from "@dlm/protocol";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { EngineConnection } from "../bridge/engine";
import { FakeEngine } from "../test/fakeEngine";
import { settle } from "../test/settle";
import { EDGE_ROWS, ListStore, WINDOW_ROWS } from "./listStore";

function setup(options: { visible?: boolean } = {}) {
  const engine = new FakeEngine();
  const connection = new EngineConnection(engine, { name: "test", version: "1" });
  const seen = { visible: options.visible ?? true };
  const list = new ListStore(connection, () => seen.visible);
  const lists = () => engine.requests.filter((request) => request.method === "downloads.list");
  return { engine, list, seen, lists };
}

/** The parameters of the last list that was asked for. */
function lastAsked(lists: () => { params: unknown }[]): Record<string, unknown> {
  return lists().at(-1)?.params as Record<string, unknown>;
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("the store of the list", () => {
  it("holds nothing and says that it is loading until the engine has answered", () => {
    const { list } = setup();

    expect(list.window.getState()).toMatchObject({
      phase: "loading",
      matching: null,
      offset: 0,
      order: [],
    });
    expect(list.rows.size).toBe(0);
  });

  it("reads the first window of everything, the newest first, and holds its rows by their numbers", async () => {
    const { engine, list, lists } = setup();
    engine.seed(3);

    list.readAgain();
    await settle();

    expect(lastAsked(lists)).toEqual({
      sort: "added",
      order: "descending",
      offset: 0,
      length: WINDOW_ROWS,
    });
    expect(list.window.getState()).toMatchObject({
      phase: "ready",
      failure: null,
      matching: 3,
      offset: 0,
      order: [3, 2, 1],
    });
    expect(list.rows.get(2)).toEqual(engine.row(2));
    expect(list.rows.size).toBe(3);
  });

  it("asks the engine for the states of a group, a text, a sort key and a direction, and never sorts or filters itself", async () => {
    const { engine, list, lists } = setup();
    engine.seed(4, (index) => ({
      file_name: ["delta.iso", "Alpha.iso", "charlie.zip", "bravo.iso"][index] ?? "",
      state: index === 2 ? "paused" : "completed",
    }));
    list.readAgain();
    await settle();

    list.setQuery({ group: "completed", text: "iso", sort: "name", order: "ascending" });
    await settle();

    expect(lastAsked(lists)).toEqual({
      states: ["completed"],
      text: "iso",
      sort: "name",
      order: "ascending",
      offset: 0,
      length: WINDOW_ROWS,
    });
    expect(list.window.getState()).toMatchObject({ phase: "ready", matching: 3, order: [2, 4, 1] });

    list.setQuery({ group: "paused", text: "" });
    await settle();
    expect(lastAsked(lists)).toEqual({
      states: ["paused", "stopped"],
      sort: "name",
      order: "ascending",
      offset: 0,
      length: WINDOW_ROWS,
    });
    expect(list.window.getState().order).toEqual([3]);
  });

  it("asks for nothing when it is told the list it already has", async () => {
    const { engine, list, lists } = setup();
    engine.seed(2);
    list.readAgain();
    await settle();

    list.setQuery({ group: "all", sort: "added" });
    await settle();

    expect(lists()).toHaveLength(1);
    expect(list.window.getState().phase).toBe("ready");
  });

  it("gives up what it held of the list before at once when another list is asked for", async () => {
    const { engine, list } = setup();
    engine.seed(5);
    list.readAgain();
    await settle();
    const held = engine.hold("downloads.list");

    list.setQuery({ group: "completed" });

    expect(list.window.getState()).toMatchObject({
      query: { group: "completed" },
      phase: "loading",
      matching: null,
      order: [],
    });
    expect(list.rows.size).toBe(0);
    held.end();
    await settle();
    expect(list.window.getState()).toMatchObject({ phase: "ready", matching: 0, order: [] });
  });

  it("drops an answer that arrives late for a list that was left", async () => {
    const { engine, list, lists } = setup();
    engine.seed(6, (index) => ({ state: index < 4 ? "completed" : "failed" }));
    const held = engine.hold("downloads.list");

    list.readAgain();
    await settle();
    // The answer for everything is on its way. The list is left for the failed downloads.
    list.setQuery({ group: "failed" });
    await settle();
    expect(lists()).toHaveLength(1);

    // It arrives now, for a list nobody looks at any more.
    held.release(1);
    await settle();
    expect(list.window.getState()).toMatchObject({
      query: { group: "failed" },
      phase: "loading",
      order: [],
    });
    expect(list.rows.size).toBe(0);

    // The list that is looked at was asked for when the late answer was out of the way.
    expect(lists()).toHaveLength(2);
    held.end();
    await settle();
    expect(list.window.getState()).toMatchObject({ phase: "ready", matching: 2, order: [6, 5] });
    expect([...list.rows.keys()]).toEqual([6, 5]);
  });

  it("holds one window of a long list, and never more rows than a window has", async () => {
    const { engine, list } = setup();
    engine.seed(2000);

    list.readAgain();
    await settle();

    const window = list.window.getState();
    expect(window.matching).toBe(2000);
    expect(window.order).toHaveLength(WINDOW_ROWS);
    expect(window.order[0]).toBe(2000);
    expect(list.rows.size).toBe(WINDOW_ROWS);
  });

  it("asks for a window around the rows that are looked at when they come near the edge of what it holds", async () => {
    const { engine, list, lists } = setup();
    engine.seed(5000);
    list.readAgain();
    list.lookAt(0, 30);
    await settle();
    expect(lists()).toHaveLength(1);

    // Rows are looked at with a hundred and more held behind them: nothing is asked for.
    list.lookAt(WINDOW_ROWS - EDGE_ROWS - 30, 30);
    await settle();
    expect(lists()).toHaveLength(1);

    // One row further, fewer than a hundred are held behind what is looked at.
    list.lookAt(WINDOW_ROWS - EDGE_ROWS - 29, 30);
    await settle();
    expect(lists()).toHaveLength(2);
    const first = WINDOW_ROWS - EDGE_ROWS - 29;
    const offset = Math.floor(first + 15 - WINDOW_ROWS / 2);
    expect(lastAsked(lists)).toMatchObject({ offset, length: WINDOW_ROWS });
    const window = list.window.getState();
    expect(window.offset).toBe(offset);
    expect(window.order).toHaveLength(WINDOW_ROWS);
    // The list is the newest first: the row at a place is the download that many from the end.
    expect(window.order[0]).toBe(5000 - offset);
    expect(list.rows.size).toBe(WINDOW_ROWS);
  });

  it("follows a jump to anywhere in the list, and to its end without a window that is half empty", async () => {
    const { engine, list, lists } = setup();
    engine.seed(5000);
    list.readAgain();
    await settle();

    list.lookAt(3000, 40);
    await settle();
    expect(list.window.getState().offset).toBe(3020 - WINDOW_ROWS / 2);

    list.lookAt(4960, 40);
    await settle();
    const window = list.window.getState();
    expect(window.offset).toBe(5000 - WINDOW_ROWS);
    expect(window.order).toHaveLength(WINDOW_ROWS);
    expect(window.order.at(-1)).toBe(1);

    // At the end there is nothing more to hold behind what is looked at: nothing is asked for.
    const asked = lists().length;
    list.lookAt(4970, 30);
    await settle();
    expect(lists()).toHaveLength(asked);
  });

  it("asks once for a window while the look moves on, and then for where the look has come to", async () => {
    const { engine, list, lists } = setup();
    engine.seed(5000);
    list.readAgain();
    await settle();
    const held = engine.hold("downloads.list");

    for (const first of [1000, 1010, 1020, 2000, 2010]) {
      list.lookAt(first, 30);
    }
    await settle();
    expect(lists()).toHaveLength(2);

    held.end();
    await settle();

    // One window for where the look was when it was asked for, one for where it is now.
    expect(lists()).toHaveLength(3);
    expect(list.window.getState().offset).toBe(2025 - WINDOW_ROWS / 2);
  });

  it("changes a row it holds at once when the engine says that it changed, without asking", async () => {
    const { engine, list, lists } = setup();
    engine.seed(3, () => ({ state: "downloading" }));
    list.readAgain();
    await settle();
    const ofTwo = vi.fn();
    const ofThree = vi.fn();
    list.rows.subscribe(2, ofTwo);
    list.rows.subscribe(3, ofThree);
    const changed: DownloadSummary = { ...(engine.row(2) as DownloadSummary), total_size: 4096 };

    const countsMayHaveChanged = list.updated(changed);
    await vi.advanceTimersByTimeAsync(2000);

    expect(countsMayHaveChanged).toBe(false);
    expect(list.rows.get(2)).toBe(changed);
    expect(ofTwo).toHaveBeenCalledTimes(1);
    expect(ofThree).not.toHaveBeenCalled();
    expect(lists()).toHaveLength(1);
  });

  it("reads the window again when a row it holds entered another state, having changed the row first", async () => {
    const { engine, list, lists } = setup();
    engine.seed(3, () => ({ state: "downloading" }));
    list.readAgain();
    await settle();
    const completed: DownloadSummary = {
      ...(engine.row(2) as DownloadSummary),
      state: "completed",
    };

    const countsMayHaveChanged = list.updated(completed);

    expect(countsMayHaveChanged).toBe(true);
    expect(list.rows.get(2)).toBe(completed);
    await vi.advanceTimersByTimeAsync(1000);
    expect(lists()).toHaveLength(2);
  });

  it("reads the window again when a row it holds changed in what the list is sorted by, and leaves the counts alone", async () => {
    const { engine, list, lists } = setup();
    engine.seed(3, (index) => ({ state: "downloading", total_size: (index + 1) * 1000 }));
    list.setQuery({ sort: "size", order: "ascending" });
    await settle();
    expect(list.window.getState().order).toEqual([1, 2, 3]);

    // The first download turns out to be the largest: its state is the one it had.
    const larger = engine.change(1, { total_size: 9000 });
    const countsMayHaveChanged = list.updated(larger);

    expect(countsMayHaveChanged).toBe(false);
    expect(list.rows.get(1)).toEqual(larger);
    await vi.advanceTimersByTimeAsync(1000);
    expect(lists()).toHaveLength(2);
    expect(list.window.getState().order).toEqual([2, 3, 1]);
  });

  it("reads the window again when a row it holds changed in what the text is looked for in", async () => {
    const { engine, list, lists } = setup();
    engine.seed(2, (index) => ({ file_name: `part-${String(index + 1)}.iso` }));
    list.setQuery({ text: "iso" });
    await settle();
    expect(list.window.getState().order).toEqual([2, 1]);

    const renamed = engine.change(2, { file_name: "part-2.zip" });
    expect(list.updated(renamed)).toBe(false);
    await vi.advanceTimersByTimeAsync(1000);

    expect(lists()).toHaveLength(2);
    expect(list.window.getState()).toMatchObject({ matching: 1, order: [1] });
    expect(list.rows.has(2)).toBe(false);
  });

  it("tells nobody of a row that says what it said before", async () => {
    const { engine, list, lists } = setup();
    engine.seed(2);
    list.readAgain();
    await settle();
    const held = list.rows.get(2);
    const ofTwo = vi.fn();
    list.rows.subscribe(2, ofTwo);

    // A write that changed nothing a row says is followed by the row as it was.
    const countsMayHaveChanged = list.updated({ ...(engine.row(2) as DownloadSummary) });
    await vi.advanceTimersByTimeAsync(2000);

    expect(countsMayHaveChanged).toBe(false);
    expect(list.rows.get(2)).toBe(held);
    expect(ofTwo).not.toHaveBeenCalled();
    expect(lists()).toHaveLength(1);
  });

  it("keeps what it was told of a row while a window was being read, and reads once more: the answer may be older", async () => {
    const { engine, list, lists } = setup();
    engine.seed(2, () => ({ state: "connecting" }));
    list.readAgain();
    await settle();
    const held = engine.hold("downloads.list");
    // A window is being read: the engine has made the answer, which travels late.
    list.readAgain();
    await settle();
    expect(held.waiting()).toBe(1);

    // What happened after the answer was made is told before the answer arrives: a name, which
    // by itself moves no row of this list and changes no count.
    const named = engine.change(1, { file_name: "named-now.iso" });
    expect(list.updated(named)).toBe(false);
    expect(list.rows.get(1)?.file_name).toBe("named-now.iso");

    held.end();
    await settle();
    // The answer knows no name for that download. The row does not go back to having none.
    expect(list.rows.get(1)?.file_name).toBe("named-now.iso");

    // And the window is read once more, for an answer that is not older than what was told.
    await vi.advanceTimersByTimeAsync(1000);
    expect(lists()).toHaveLength(3);
    expect(list.rows.get(1)).toEqual(engine.row(1));
  });

  it("keeps no more rows for an answer that is on its way than a window holds", async () => {
    const { engine, list } = setup();
    engine.seed(WINDOW_ROWS + 100, () => ({ state: "connecting" }));
    const held = engine.hold("downloads.list");
    list.readAgain();
    await settle();

    // More downloads are told of than a window has rows, while the answer is on its way.
    for (let id = 1; id <= WINDOW_ROWS + 100; id += 1) {
      list.updated(engine.change(id, { state: "downloading" }));
    }
    held.end();
    await settle();

    // The first of them were kept, and their rows are as they were told. The rest have the
    // rows of the answer, until the window is read once more.
    expect(list.rows.get(WINDOW_ROWS)?.state).toBe("downloading");
    expect(list.rows.get(WINDOW_ROWS + 1)?.state).toBe("connecting");
    await vi.advanceTimersByTimeAsync(1000);
    expect(list.rows.get(WINDOW_ROWS + 1)?.state).toBe("downloading");
  });

  it("reads the window again for a download whose row it does not hold: it may belong in it now", async () => {
    const { engine, list, lists } = setup();
    engine.seed(3, () => ({ state: "completed" }));
    list.setQuery({ group: "failed" });
    await settle();
    expect(list.window.getState().order).toEqual([]);

    // The engine's record changes, and the page is told as an event would tell it.
    const failed = engine.change(2, { state: "failed", error: "http_404" });
    expect(list.updated(failed)).toBe(true);
    await vi.advanceTimersByTimeAsync(1000);

    expect(lists()).toHaveLength(2);
    expect(list.window.getState()).toMatchObject({ matching: 1, order: [2] });
    expect(list.rows.get(2)).toEqual(failed);
  });

  it("reads the window again when a download was added or removed", async () => {
    const { engine, list, lists } = setup();
    engine.seed(2);
    list.readAgain();
    await settle();

    engine.add();
    list.added();
    await vi.advanceTimersByTimeAsync(1000);
    expect(list.window.getState()).toMatchObject({ matching: 3, order: [3, 2, 1] });

    engine.remove(2);
    list.removed();
    await vi.advanceTimersByTimeAsync(1000);
    expect(list.window.getState()).toMatchObject({ matching: 2, order: [3, 1] });
    expect(list.rows.has(2)).toBe(false);
    expect(lists()).toHaveLength(3);
  });

  it("keeps the rows that say the same when it reads again, so that nothing is painted for them", async () => {
    const { engine, list } = setup();
    engine.seed(3);
    list.readAgain();
    await settle();
    const before = { one: list.rows.get(1), order: list.window.getState().order };
    const ofOne = vi.fn();
    const ofTwo = vi.fn();
    list.rows.subscribe(1, ofOne);
    list.rows.subscribe(2, ofTwo);

    engine.change(2, { state: "paused" });
    list.readAgain();
    await settle();

    expect(list.rows.get(1)).toBe(before.one);
    expect(list.window.getState().order).toBe(before.order);
    expect(ofOne).not.toHaveBeenCalled();
    expect(ofTwo).toHaveBeenCalledTimes(1);
    expect(list.rows.get(2)?.state).toBe("paused");
  });

  it("goes back to where the list ends when the list became shorter than the window it held", async () => {
    const { engine, list, lists } = setup();
    engine.seed(3000, () => ({ state: "queued" }));
    list.setQuery({ group: "waiting" });
    await settle();
    list.lookAt(2900, 40);
    await settle();
    expect(list.window.getState().offset).toBe(3000 - WINDOW_ROWS);

    // All but a hundred of them leave the group while the page looks at its end.
    for (let id = 101; id <= 3000; id += 1) {
      engine.change(id, { state: "completed" });
    }
    list.everythingIsStale();
    await vi.advanceTimersByTimeAsync(1000);

    expect(list.window.getState()).toMatchObject({ matching: 100, offset: 0 });
    expect(list.window.getState().order).toHaveLength(100);
    expect(lastAsked(lists)).toMatchObject({ offset: 0 });
  });

  it("says why a reading failed, keeps what it held, and reads again when asked", async () => {
    const { engine, list } = setup();
    engine.seed(2);
    list.readAgain();
    await settle();

    engine.failNext("downloads.list", "internal", "internal error (reference 000003)");
    list.readAgain();
    await settle();
    expect(list.window.getState()).toMatchObject({
      phase: "failed",
      failure: "internal error (reference 000003)",
      matching: 2,
      order: [2, 1],
    });
    expect(list.rows.size).toBe(2);

    list.readAgain();
    await settle();
    expect(list.window.getState()).toMatchObject({ phase: "ready", failure: null });
  });

  it("asks for nothing while the page cannot be seen, and reads what was wanted when it is seen", async () => {
    const { engine, list, seen, lists } = setup({ visible: false });
    engine.seed(2);

    list.readAgain();
    list.added();
    list.setQuery({ group: "waiting" });
    await vi.advanceTimersByTimeAsync(5000);
    expect(lists()).toHaveLength(0);
    expect(vi.getTimerCount()).toBe(0);

    seen.visible = true;
    list.readAgain();
    await settle();
    expect(lists()).toHaveLength(1);
    expect(list.window.getState()).toMatchObject({ phase: "ready", matching: 2 });
  });
});

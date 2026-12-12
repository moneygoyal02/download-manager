import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { EngineConnection } from "../bridge/engine";
import { FakeEngine } from "../test/fakeEngine";
import { settle } from "../test/settle";
import { CountsStore } from "./countsStore";

function setup(options: { visible?: boolean } = {}) {
  const engine = new FakeEngine();
  const connection = new EngineConnection(engine, { name: "test", version: "1" });
  const seen = { visible: options.visible ?? true };
  const counts = new CountsStore(connection, () => seen.visible);
  return { engine, counts, seen };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("the store of the counts", () => {
  it("holds no counts until the engine has counted, and invents none", () => {
    const { counts } = setup();

    expect(counts.state.getState()).toEqual({ counts: null, failure: null });
  });

  it("holds what the engine counted, state by state", async () => {
    const { engine, counts } = setup();
    engine.seed(5, (index) => ({ state: index < 3 ? "completed" : "queued" }));

    counts.readAgain();
    await settle();

    expect(counts.state.getState().counts).toMatchObject({
      all: 5,
      completed: 3,
      queued: 2,
      downloading: 0,
    });
    expect(engine.requests.at(-1)).toEqual({ method: "downloads.counts", params: null });
  });

  it("reads again at most twice a second, however often it is told that a count may have changed", async () => {
    const { engine, counts } = setup();
    counts.readAgain();
    await settle();
    const before = engine.count("downloads.counts");

    // A thousand times in a second, the first of them a moment after the counts were read.
    for (let event = 0; event < 1000; event += 1) {
      engine.seed(1);
      counts.stale();
      await vi.advanceTimersByTimeAsync(1);
    }
    await vi.advanceTimersByTimeAsync(1000);

    // Half a second after the reading before them, and half a second after that.
    expect(engine.count("downloads.counts") - before).toBe(2);
    expect(counts.state.getState().counts?.all).toBe(1000);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("says why a reading failed and keeps the counts it had", async () => {
    const { engine, counts } = setup();
    engine.seed(2);
    counts.readAgain();
    await settle();

    engine.failNext("downloads.counts", "internal", "internal error (reference 000004)");
    counts.readAgain();
    await settle();

    expect(counts.state.getState()).toMatchObject({
      counts: { all: 2 },
      failure: "internal error (reference 000004)",
    });

    counts.readAgain();
    await settle();
    expect(counts.state.getState().failure).toBeNull();
  });

  it("asks for nothing while the page cannot be seen", async () => {
    const { engine, counts, seen } = setup({ visible: false });

    counts.readAgain();
    counts.stale();
    await vi.advanceTimersByTimeAsync(5000);
    expect(engine.requests).toEqual([]);

    seen.visible = true;
    counts.readAgain();
    await settle();
    expect(engine.count("downloads.counts")).toBe(1);
  });
});

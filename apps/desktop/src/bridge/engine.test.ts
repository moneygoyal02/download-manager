import type { Settings } from "@dlm/protocol";
import { describe, expect, it, vi } from "vitest";

import { FakeEngine } from "../test/fakeEngine";
import { EngineConnection, EngineError } from "./engine";

function connect(engine: FakeEngine): EngineConnection {
  return new EngineConnection(engine, { name: "test", version: "1.2.3" });
}

describe("EngineConnection", () => {
  it("shakes hands once before the first call, however many calls start together", async () => {
    const engine = new FakeEngine();
    const connection = connect(engine);

    const [settings, info] = await Promise.all([
      connection.call("settings.get"),
      connection.call("engine.info"),
    ]);

    expect(settings).toEqual(engine.settings);
    expect(info.engine_version).toBe("9.9.9");
    expect(engine.requests[0]).toEqual({
      method: "engine.hello",
      params: { protocols: [1], client: { role: "ui", name: "test", version: "1.2.3" } },
    });
    expect(engine.count("engine.hello")).toBe(1);
  });

  it("sends no params field for methods that take none", async () => {
    const engine = new FakeEngine();
    const sent: unknown[] = [];
    const recording = {
      request: (envelope: unknown) => {
        sent.push(envelope);
        return engine.request(envelope);
      },
      subscribe: engine.subscribe.bind(engine),
    };

    await new EngineConnection(recording, { name: "test", version: "1" }).call("settings.get");

    expect(sent[1]).toEqual({ v: 1, id: 2, method: "settings.get" });
  });

  it("turns an error response into an EngineError carrying the engine's code", async () => {
    const engine = new FakeEngine();
    const connection = connect(engine);
    engine.failNext("settings.set", "bad_request", "invalid parameters");

    const attempt = connection.call("settings.set", { general: { theme: "dark" } });

    await expect(attempt).rejects.toMatchObject({
      name: "EngineError",
      code: "bad_request",
      message: "invalid parameters",
    });
  });

  it("reports an unreachable engine as a retryable transport error and retries the handshake later", async () => {
    const engine = new FakeEngine();
    const connection = connect(engine);
    engine.unreachable = true;

    const failure = await connection.call("settings.get").catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(EngineError);
    expect(failure).toMatchObject({ code: "transport", retryable: true });

    engine.unreachable = false;
    await expect(connection.call("settings.get")).resolves.toEqual(engine.settings);
  });

  it("rejects a response it cannot understand instead of passing it on", async () => {
    const broken = {
      request: () => Promise.resolve({ unexpected: true }),
      subscribe: () => Promise.resolve(() => undefined),
    };

    const attempt = new EngineConnection(broken, { name: "test", version: "1" }).call(
      "settings.get",
    );

    await expect(attempt).rejects.toMatchObject({ code: "transport" });
  });

  it("delivers events to listeners and subscribes to each topic once", async () => {
    const engine = new FakeEngine();
    const connection = connect(engine);
    const first = vi.fn();
    const second = vi.fn();
    const changed: Settings = { general: { theme: "dark", close_button: "quit" } };

    const removeFirst = await connection.on("settings.changed", first);
    await connection.on("settings.changed", second);
    engine.announceSettings(changed);

    expect(first).toHaveBeenCalledExactlyOnceWith(changed);
    expect(second).toHaveBeenCalledExactlyOnceWith(changed);
    expect(engine.count("events.subscribe")).toBe(1);

    removeFirst();
    engine.announceSettings({ general: { theme: "light", close_button: "quit" } });
    expect(first).toHaveBeenCalledTimes(1);
    expect(second).toHaveBeenCalledTimes(2);
  });

  it("asks once for the listeners of one topic that come together", async () => {
    const engine = new FakeEngine();
    const connection = connect(engine);

    await Promise.all([
      connection.on("download.added", vi.fn()),
      connection.on("download.updated", vi.fn()),
      connection.on("download.removed", vi.fn()),
      connection.on("download.progress", vi.fn()),
    ]);

    const asked = engine.requests.filter((request) => request.method === "events.subscribe");
    expect(asked).toHaveLength(1);
    expect(asked[0]?.params).toEqual({ topics: ["downloads", "progress"] });
    expect(engine.following()).toEqual(["downloads", "progress"]);
  });

  it("tells the engine to stop sending a topic when the last listener of its events is gone", async () => {
    const engine = new FakeEngine();
    const connection = connect(engine);
    const added = vi.fn();
    const removeAdded = await connection.on("download.added", added);
    const removeUpdated = await connection.on("download.updated", vi.fn());
    const removeNumbers = await connection.on("download.progress", vi.fn());

    // Another event of the topic is still listened for: the engine goes on sending it.
    removeAdded();
    await Promise.resolve();
    await Promise.resolve();
    expect(engine.count("events.unsubscribe")).toBe(0);

    removeUpdated();
    removeNumbers();
    await vi.waitFor(() => {
      expect(engine.following()).toEqual([]);
    });

    // Listeners that go together are one request.
    const stopped = engine.requests.filter((request) => request.method === "events.unsubscribe");
    expect(stopped).toHaveLength(1);
    expect(stopped[0]?.params).toEqual({ topics: ["downloads", "progress"] });
    engine.add();
    expect(added).not.toHaveBeenCalled();
    expect(engine.sent).toEqual([]);
  });

  it("follows a topic again for a listener that comes back", async () => {
    const engine = new FakeEngine();
    const connection = connect(engine);
    const remove = await connection.on("download.progress", vi.fn());
    remove();
    await vi.waitFor(() => {
      expect(engine.following()).toEqual([]);
    });

    const numbers = vi.fn();
    await connection.on("download.progress", numbers);
    engine.progress([[7, 1024, 512, 1]]);

    expect(engine.following()).toEqual(["progress"]);
    expect(numbers).toHaveBeenCalledExactlyOnceWith({
      t: 1_796_124_537_000,
      rows: [[7, 1024, 512, 1]],
    });
  });

  it("follows exactly what is listened for when listeners come and go one after the other", async () => {
    const engine = new FakeEngine();
    const connection = connect(engine);
    await connection.on("settings.changed", vi.fn());

    const coming = connection.on("download.progress", vi.fn());
    const remove = await coming;
    remove();
    await connection.on("download.added", vi.fn());

    expect(engine.following()).toEqual(["downloads", "settings"]);
  });

  it("leaves no listener behind when the engine refuses to send its topic", async () => {
    const engine = new FakeEngine();
    const connection = connect(engine);
    const listener = vi.fn();
    engine.failNext("events.subscribe", "internal", "internal error (reference 000002)");

    await expect(connection.on("download.added", listener)).rejects.toMatchObject({
      code: "internal",
    });
    await connection.on("download.updated", vi.fn());
    engine.add();

    expect(listener).not.toHaveBeenCalled();
    expect(engine.following()).toEqual(["downloads"]);
  });

  it("hears that events were lost without subscribing to anything, as that is sent under no topic", async () => {
    const engine = new FakeEngine();
    const connection = connect(engine);
    const lost = vi.fn();

    await connection.on("events.lost", lost);
    engine.announceLost(904);

    expect(lost).toHaveBeenCalledExactlyOnceWith({ count: 904 });
    expect(engine.count("events.subscribe")).toBe(0);
  });

  it("ignores messages on the event channel that are not events", async () => {
    const engine = new FakeEngine();
    const connection = connect(engine);
    const listener = vi.fn();
    let deliver: (event: unknown) => void = () => undefined;
    const transport = {
      request: engine.request.bind(engine),
      subscribe: (onEvent: (event: unknown) => void) => {
        deliver = onEvent;
        return Promise.resolve(() => undefined);
      },
    };
    const raw = new EngineConnection(transport, { name: "test", version: "1" });

    await raw.on("settings.changed", listener);
    deliver(null);
    deliver("text");
    deliver({ event: "something.else", data: 1 });

    expect(listener).not.toHaveBeenCalled();
    expect(connection).toBeDefined();
  });
});

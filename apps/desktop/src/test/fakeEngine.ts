import type { EngineInfo, ErrorCode, Settings } from "@dlm/protocol";

import type { Transport } from "../bridge/transport";

interface PlannedFailure {
  method: string;
  code: ErrorCode;
  message: string;
}

/**
 * A stand-in for the engine that follows the same protocol rules: the handshake comes first, and
 * events go only to a client that subscribed. Used by interface tests in place of the desktop shell.
 */
export class FakeEngine implements Transport {
  /** The settings of an engine that was told nothing: those of the window, and those of its downloads. */
  settings: Settings = {
    general: { theme: "system", close_button: "tray" },
    engine: {
      mode: "balanced",
      proxy: { kind: "system" },
      changed_source: "start_over",
      history: { days: 30, entries: 10000 },
      snapshots: true,
    },
  };
  /**
   * What the engine says about itself: as an engine that runs downloads says it. A test that wants
   * an engine that says less, or more, puts another value here before the interface asks.
   */
  info: EngineInfo = {
    engine_version: "9.9.9",
    protocol: 1,
    capabilities: ["settings", "downloads"],
    schema_version: 1,
    paths: {
      data_dir: "/data",
      logs_dir: "/logs",
      cache_dir: "/cache",
      database_file: "/data/dlm.sqlite3",
    },
    mode: "balanced",
    credentials_kept: true,
  };
  /** Every request received, in order. */
  readonly requests: { method: string; params: unknown }[] = [];
  /** When true, requests fail before reaching the engine, as if the shell were gone. */
  unreachable = false;

  private handshakeDone = false;
  private planned: PlannedFailure | null = null;
  private deliver: ((event: unknown) => void) | null = null;
  private readonly topics = new Set<string>();

  /** Makes the next request for `method` fail with the given error. */
  failNext(method: string, code: ErrorCode, message: string): void {
    this.planned = { method, code, message };
  }

  /** Sends a `settings.changed` event, as the engine does when another client changes a setting. */
  announceSettings(settings: Settings): void {
    this.settings = settings;
    if (this.topics.has("settings")) {
      this.deliver?.({ v: 1, event: "settings.changed", data: settings });
    }
  }

  /**
   * Sends an `events.lost` event, as the engine does when it dropped events that were meant for
   * this session. It is sent under no topic: a session is told, whatever it follows.
   */
  announceLost(count: number): void {
    this.deliver?.({ v: 1, event: "events.lost", data: { count } });
  }

  count(method: string): number {
    return this.requests.filter((request) => request.method === method).length;
  }

  request(envelope: unknown): Promise<unknown> {
    if (this.unreachable) {
      return Promise.reject(new Error("the shell did not answer"));
    }
    const { id, method, params } = envelope as { id: number; method: string; params?: unknown };
    this.requests.push({ method, params: params ?? null });

    const fail = (code: ErrorCode, message: string) =>
      Promise.resolve({ v: 1, id, ok: false, error: { code, message, retryable: false } });
    const succeed = (result: unknown) => Promise.resolve({ v: 1, id, ok: true, result });

    if (this.planned?.method === method) {
      const { code, message } = this.planned;
      this.planned = null;
      return fail(code, message);
    }
    if (!this.handshakeDone && method !== "engine.hello") {
      return fail("handshake_required", "engine.hello must be the first request");
    }

    switch (method) {
      case "engine.hello":
        this.handshakeDone = true;
        return succeed({
          protocol: 1,
          engine_version: this.info.engine_version,
          role: "ui",
          capabilities: this.info.capabilities,
        });
      case "engine.info":
        return succeed(this.info);
      case "settings.get":
        return succeed(this.settings);
      case "settings.set": {
        // Only the settings of the window are changed through the interface so far. What the
        // engine holds beside them stays as it is, as in the engine.
        const patch = params as { general?: Partial<Settings["general"]> };
        this.settings = {
          ...this.settings,
          general: { ...this.settings.general, ...patch.general },
        };
        return succeed(this.settings);
      }
      case "events.subscribe":
        for (const topic of (params as { topics: string[] }).topics) {
          this.topics.add(topic);
        }
        return succeed({ topics: [...this.topics] });
      default:
        return fail("unknown_method", `unknown method: ${method}`);
    }
  }

  subscribe(onEvent: (event: unknown) => void): Promise<() => void> {
    this.deliver = onEvent;
    return Promise.resolve(() => {
      this.deliver = null;
    });
  }
}

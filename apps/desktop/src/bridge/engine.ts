import {
  EVENT_TOPICS,
  PROTOCOL_VERSION,
  type ErrorCode,
  type EventMap,
  type EventName,
  type HelloResult,
  type MethodMap,
  type MethodName,
  type Topic,
} from "@dlm/protocol";

import type { Transport } from "./transport";

/** A failure reported by the engine, or a failure to reach it at all (`transport`). */
export class EngineError extends Error {
  readonly code: ErrorCode | "transport";
  readonly retryable: boolean;

  constructor(code: ErrorCode | "transport", message: string, retryable = false) {
    super(message);
    this.name = "EngineError";
    this.code = code;
    this.retryable = retryable;
  }
}

export interface ClientDescription {
  name: string;
  version: string;
}

type ParamsOf<M extends MethodName> = MethodMap[M]["params"];
type ResultOf<M extends MethodName> = MethodMap[M]["result"];
/** Methods without parameters are called with their name alone. */
type ArgumentsOf<M extends MethodName> = ParamsOf<M> extends null ? [] : [params: ParamsOf<M>];
type Listener = (data: unknown) => void;

/**
 * One session with the engine.
 *
 * The handshake happens once, before the first call, however many calls start at the same time.
 * Every value this class returns came from the engine; it invents nothing.
 *
 * The engine sends the events of a topic for as long as somebody here listens for one of them,
 * and no longer: when the last such listener is removed, the engine is told to stop
 * (`events.unsubscribe`). What it is not asked for it does not make, which matters most for
 * the numbers of the downloads at work (docs/api.md, section 1.7).
 */
export class EngineConnection {
  private readonly transport: Transport;
  private readonly client: ClientDescription;
  private nextId = 1;
  private handshake: Promise<HelloResult> | null = null;
  private delivery: Promise<unknown> | null = null;
  private readonly listeners = new Map<EventName, Set<Listener>>();
  /** The topics the engine was told to send, and has not been told to stop sending. */
  private readonly followed = new Set<Topic>();
  /** What is listened for has changed since the engine was last told. */
  private topicsChanged = false;
  /** The one task that tells the engine, while it runs. */
  private telling: Promise<void> | null = null;

  constructor(transport: Transport, client: ClientDescription) {
    this.transport = transport;
    this.client = client;
  }

  /** Performs the handshake, or returns the result of the one already made. */
  connect(): Promise<HelloResult> {
    this.handshake ??= this.send("engine.hello", {
      protocols: [PROTOCOL_VERSION],
      client: { role: "ui", name: this.client.name, version: this.client.version },
    }).catch((error: unknown) => {
      // A failed handshake may be retried by the next call.
      this.handshake = null;
      throw error;
    });
    return this.handshake;
  }

  /** Calls a method and resolves with its result, or rejects with an {@link EngineError}. */
  async call<M extends MethodName>(method: M, ...args: ArgumentsOf<M>): Promise<ResultOf<M>> {
    await this.connect();
    return this.send(method, (args[0] ?? null) as ParamsOf<M>);
  }

  /**
   * Registers a listener for an event. Resolves, once the engine sends the event, with a
   * function that removes the listener.
   *
   * An event that is sent under no topic has nothing to subscribe to: the engine sends it to
   * the session it concerns, and listening is all there is to do.
   */
  async on<E extends EventName>(
    event: E,
    listener: (data: EventMap[E]) => void,
  ): Promise<() => void> {
    const registered = listener as Listener;
    let listeners = this.listeners.get(event);
    if (listeners === undefined) {
      listeners = new Set();
      this.listeners.set(event, listeners);
    }
    const ofThisEvent = listeners;
    ofThisEvent.add(registered);

    const remove = () => {
      if (ofThisEvent.delete(registered)) {
        // Whether the engine could be told is nothing the one who stops listening waits for:
        // an event that still arrives finds no listener, and the next change tells it again.
        this.tellTheEngine().catch(() => undefined);
      }
    };

    try {
      this.delivery ??= this.transport.subscribe((message) => {
        this.dispatch(message);
      });
      await this.delivery;
      await this.tellTheEngine();
    } catch (error) {
      remove();
      throw error;
    }
    return remove;
  }

  /** The topics somebody listens for at this moment. */
  private wantedTopics(): Set<Topic> {
    const wanted = new Set<Topic>();
    for (const [event, listeners] of this.listeners) {
      const topic = EVENT_TOPICS[event];
      if (topic !== null && listeners.size > 0) {
        wanted.add(topic);
      }
    }
    return wanted;
  }

  /**
   * Brings what the engine sends into line with what is listened for. One task does it,
   * however many listeners come and go meanwhile: each of them waits for the same task, which
   * looks again for as long as something has changed.
   */
  private tellTheEngine(): Promise<void> {
    this.topicsChanged = true;
    this.telling ??= this.tell();
    return this.telling;
  }

  private async tell(): Promise<void> {
    try {
      while (this.topicsChanged) {
        this.topicsChanged = false;
        // What is listened for is looked at a moment later, so that listeners which come or
        // go together are told to the engine in one request.
        await Promise.resolve();
        const wanted = this.wantedTopics();
        const begin = [...wanted].filter((topic) => !this.followed.has(topic));
        const end = [...this.followed].filter((topic) => !wanted.has(topic));
        if (begin.length > 0) {
          await this.call("events.subscribe", { topics: begin });
          for (const topic of begin) {
            this.followed.add(topic);
          }
          this.topicsChanged = true;
        } else if (end.length > 0) {
          await this.call("events.unsubscribe", { topics: end });
          for (const topic of end) {
            this.followed.delete(topic);
          }
          this.topicsChanged = true;
        }
      }
    } finally {
      this.telling = null;
    }
  }

  private async send<M extends MethodName>(method: M, params: ParamsOf<M>): Promise<ResultOf<M>> {
    const id = this.nextId;
    this.nextId += 1;
    const request =
      params === null
        ? { v: PROTOCOL_VERSION, id, method }
        : { v: PROTOCOL_VERSION, id, method, params };

    let response: unknown;
    try {
      response = await this.transport.request(request);
    } catch (error) {
      throw new EngineError("transport", describe(error), true);
    }
    return readResponse<M>(response, id);
  }

  private dispatch(message: unknown): void {
    if (!isRecord(message) || typeof message.event !== "string") {
      return;
    }
    const listeners = this.listeners.get(message.event as EventName);
    if (listeners === undefined) {
      return;
    }
    for (const listener of listeners) {
      listener(message.data);
    }
  }
}

function readResponse<M extends MethodName>(response: unknown, id: number): ResultOf<M> {
  if (!isRecord(response) || response.id !== id || typeof response.ok !== "boolean") {
    throw new EngineError("transport", "The engine sent a response that could not be understood.");
  }
  if (response.ok) {
    return response.result as ResultOf<M>;
  }
  const error = response.error;
  if (isRecord(error) && typeof error.code === "string" && typeof error.message === "string") {
    throw new EngineError(error.code as ErrorCode, error.message, error.retryable === true);
  }
  throw new EngineError("transport", "The engine reported a failure without saying why.");
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function describe(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }
  return typeof error === "string" ? error : "The engine could not be reached.";
}

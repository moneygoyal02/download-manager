import {
  EVENT_TOPICS,
  LIMITS,
  type DownloadCounts,
  type DownloadState,
  type DownloadSummary,
  type EngineInfo,
  type ErrorCode,
  type EventMap,
  type EventName,
  type IdsResult,
  type ListParams,
  type ListResult,
  type MethodMap,
  type MethodName,
  type ProgressRow,
  type Settings,
  type Topic,
} from "@dlm/protocol";

import type { Transport } from "../bridge/transport";

interface PlannedFailure {
  method: string;
  code: ErrorCode;
  message: string;
}

/** A request the engine refuses, with the code it refuses it with. */
class Refusal extends Error {
  readonly code: ErrorCode;

  constructor(code: ErrorCode, message: string) {
    super(message);
    this.code = code;
  }
}

/**
 * What the fake answers each method with. The parameters and the result of a method are the
 * generated ones, so the type checker holds every answer to the protocol: a method whose
 * declaration changes no longer fits here until this file follows.
 */
type Answers = { [M in MethodName]?: (params: MethodMap[M]["params"]) => MethodMap[M]["result"] };

/** Answers to one method that are held back until a test lets them go. */
export interface HeldAnswers {
  /** How many answers wait. */
  waiting(): number;
  /** Lets the oldest answers go, in the order they were asked for: all of them, or so many. */
  release(count?: number): void;
  /** Lets go of everything that waits, and holds nothing back from here on. */
  end(): void;
}

// The tests name no remote address as it is written (`cargo xtask check-architecture`): an
// address is put together from its parts.
const SCHEME = "https";

/** Why one download of a request for many was left alone, as the engine says it. */
function refusalOf(code: ErrorCode, message: string): IdsResult["refused"][number]["error"] {
  return { code, message, retryable: false };
}

/** Every state of the vocabulary, for a test that wants a download in each. */
export const EVERY_STATE: readonly DownloadState[] = [
  "queued",
  "connecting",
  "downloading",
  "waiting_retry",
  "needs_attention",
  "paused",
  "stopped",
  "verifying",
  "processing",
  "completed",
  "failed",
];

/** The states in which the engine is at work on a download. */
const AT_WORK: readonly DownloadState[] = [
  "connecting",
  "downloading",
  "waiting_retry",
  "verifying",
];

/** What a download that waits for the user can wait for and be started all the same. */
const TRY_AGAIN_ANSWERS = ["url_expired", "disk_full", "proxy_setting"];

type Verb = "start" | "pause" | "resume" | "stop";

/**
 * What a command does to a download in a state, by the table of docs/api.md, section 1.9: the
 * state it leads to, nothing where the download is there already, or a refusal.
 */
function stepOf(verb: Verb, row: DownloadSummary): DownloadState | "nothing" | "refused" {
  const { state } = row;
  if (AT_WORK.includes(state)) {
    return verb === "pause" ? "paused" : verb === "stop" ? "stopped" : "nothing";
  }
  if (state === "queued") {
    return verb === "pause" ? "paused" : verb === "stop" ? "stopped" : "nothing";
  }
  switch (verb) {
    case "start":
      if (state === "paused" || state === "stopped" || state === "failed") {
        return "queued";
      }
      return state === "needs_attention" && TRY_AGAIN_ANSWERS.includes(row.attention ?? "")
        ? "queued"
        : "refused";
    case "resume":
      return state === "paused" ? "queued" : "refused";
    case "pause":
      return state === "paused" ? "nothing" : "refused";
    case "stop":
      return state === "stopped" ? "nothing" : state === "paused" ? "stopped" : "refused";
  }
}

/** Why nothing is done to a download that rests in a state, in the engine's words. */
function restsIn(state: DownloadState): string {
  switch (state) {
    case "completed":
      return "is complete";
    case "failed":
      return "has failed";
    case "stopped":
      return "is stopped";
    case "paused":
      return "is paused";
    case "needs_attention":
      return "waits for an answer";
    default:
      return "is not at rest";
  }
}

/**
 * A stand-in for the engine that follows the same protocol rules: the handshake comes first,
 * events go only to a client that follows their topic, a list is a window of what matches in
 * the order that was asked for, the counts are those of the record, and a command does to a
 * download what the table of the protocol says. Used by the tests of the interface in place of
 * the desktop shell; it is the one place where those tests say what an engine does.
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
  /** The name of every event that was sent to the client, in order. */
  readonly sent: EventName[] = [];
  /** When true, requests fail before reaching the engine, as if the shell were gone. */
  unreachable = false;
  /**
   * While true, a download at work that is told to pause or to stop, or is removed, goes on
   * as it is until the test lets it come to rest (`comeToRest`): the engine answers such a
   * command at once, and the download hands its bytes to the disk first.
   */
  restsLater = false;
  /** The completed downloads whose files a removal deleted, by their numbers, in that order. */
  readonly deletedFiles: number[] = [];
  /**
   * Completed downloads whose file is no longer the one the download left. A removal that is to
   * delete the file is refused for them, and they stay on record.
   */
  readonly filesOfOthers = new Set<number>();

  private handshakeDone = false;
  private planned: PlannedFailure | null = null;
  private deliver: ((event: unknown) => void) | null = null;
  private readonly topics = new Set<Topic>();
  /** The downloads on record, by number. */
  private readonly rows = new Map<number, DownloadSummary>();
  private nextDownload = 1;
  private readonly held = new Map<MethodName, (() => void)[]>();
  /** While true, what happens to the record is told to nobody. */
  private quiet = false;
  /** What each download becomes that was told to come to rest and has not yet: a state, or gone. */
  private readonly resting = new Map<number, { state: DownloadState } | { deleteFile: boolean }>();

  private readonly answers: Answers = {
    "engine.hello": () => {
      if (this.handshakeDone) {
        throw new Refusal("bad_request", "the handshake has already been completed");
      }
      this.handshakeDone = true;
      return {
        protocol: 1,
        engine_version: this.info.engine_version,
        role: "ui",
        capabilities: this.info.capabilities,
      };
    },
    "engine.info": () => this.info,
    "settings.get": () => this.settings,
    "settings.set": (patch) => {
      // Only the settings of the window are changed through the interface so far. What the
      // engine holds beside them stays as it is, as in the engine.
      this.settings = {
        ...this.settings,
        general: { ...this.settings.general, ...patch.general },
      };
      return this.settings;
    },
    "events.subscribe": ({ topics }) => {
      for (const topic of topics) {
        this.topics.add(topic);
      }
      return { topics: [...this.topics] };
    },
    "events.unsubscribe": ({ topics }) => {
      for (const topic of topics) {
        this.topics.delete(topic);
      }
      return { topics: [...this.topics] };
    },
    "downloads.list": (params) => this.list(params),
    "downloads.counts": () => this.counts(),
    "downloads.start": ({ ids }) => this.command("start", ids),
    "downloads.pause": ({ ids }) => this.command("pause", ids),
    "downloads.resume": ({ ids }) => this.command("resume", ids),
    "downloads.stop": ({ ids }) => this.command("stop", ids),
    "downloads.remove": ({ ids, delete_file: deleteFile }) => this.removeMany(ids, deleteFile),
  };

  /** Makes the next request for `method` fail with the given error. */
  failNext(method: string, code: ErrorCode, message: string): void {
    this.planned = { method, code, message };
  }

  /** Sends a `settings.changed` event, as the engine does when another client changes a setting. */
  announceSettings(settings: Settings): void {
    this.settings = settings;
    this.send("settings.changed", settings);
  }

  /**
   * Sends an `events.lost` event, as the engine does when it dropped events that were meant for
   * this session. It is sent under no topic: a session is told, whatever it follows.
   */
  announceLost(count: number): void {
    this.send("events.lost", { count });
  }

  count(method: string): number {
    return this.requests.filter((request) => request.method === method).length;
  }

  /** The topics the client follows at this moment. */
  following(): Topic[] {
    return [...this.topics].sort();
  }

  // --- The downloads on record, and what a test does to them -------------------------------

  /** A download on record, as its row is now. */
  row(id: number): DownloadSummary | undefined {
    return this.rows.get(id);
  }

  /**
   * Puts a download on record and tells whoever follows the downloads, as the engine does. What
   * the row is not given it has as a download that was just added.
   */
  add(given: Partial<DownloadSummary> = {}): DownloadSummary {
    const row = this.record(given);
    this.send("download.added", row);
    return row;
  }

  /**
   * Puts downloads on record without a word about them: a history that was there before the
   * page was. `make` says what the download at each place is given.
   */
  seed(count: number, make: (index: number) => Partial<DownloadSummary> = () => ({})): void {
    for (let index = 0; index < count; index += 1) {
      this.record(make(index));
    }
  }

  /** Changes the row of a download and tells whoever follows the downloads. */
  change(id: number, patch: Partial<DownloadSummary>): DownloadSummary {
    const before = this.rows.get(id);
    if (before === undefined) {
      throw new Error(`the fake engine has no download ${String(id)}`);
    }
    const row = { ...before, ...patch, id };
    this.rows.set(id, row);
    this.send("download.updated", row);
    return row;
  }

  /**
   * Takes a download off the record and tells whoever follows the downloads, with the row as it
   * was.
   */
  remove(id: number): void {
    const row = this.rows.get(id);
    if (row === undefined) {
      throw new Error(`the fake engine has no download ${String(id)}`);
    }
    this.rows.delete(id);
    this.send("download.removed", row);
  }

  /**
   * Lets every download come to rest that was told to and has not yet (`restsLater`): each is
   * in the state its command led to, or gone, and whoever follows the downloads is told.
   */
  comeToRest(): void {
    const resting = [...this.resting];
    this.resting.clear();
    for (const [id, becomes] of resting) {
      if ("state" in becomes) {
        this.change(id, { state: becomes.state });
      } else {
        this.removeWithItsFile(id, becomes.deleteFile);
      }
    }
  }

  /** Sends the numbers of downloads at work, to a client that follows them. */
  progress(rows: ProgressRow[], t = 1_796_124_537_000): void {
    this.send("download.progress", { t, rows });
  }

  /**
   * Changes the record without a word to the client: what happened while the client fell behind
   * and the engine dropped the events that would have told it.
   */
  quietly(change: () => void): void {
    this.quiet = true;
    try {
      change();
    } finally {
      this.quiet = false;
    }
  }

  /**
   * Holds back every answer to `method` from here on, until the test lets it go. An answer is
   * made when it is asked for, as the engine reads at that moment, and travels late.
   */
  hold(method: MethodName): HeldAnswers {
    const waiting: (() => void)[] = [];
    this.held.set(method, waiting);
    const release = (count = waiting.length) => {
      for (const answer of waiting.splice(0, count)) {
        answer();
      }
    };
    return {
      waiting: () => waiting.length,
      release,
      end: () => {
        this.held.delete(method);
        release();
      },
    };
  }

  // --- The transport ------------------------------------------------------------------------

  request(envelope: unknown): Promise<unknown> {
    if (this.unreachable) {
      return Promise.reject(new Error("the shell did not answer"));
    }
    const { id, method, params } = envelope as { id: number; method: string; params?: unknown };
    this.requests.push({ method, params: params ?? null });

    const fail = (code: ErrorCode, message: string) =>
      Promise.resolve({ v: 1, id, ok: false, error: { code, message, retryable: false } });

    if (this.planned?.method === method) {
      const { code, message } = this.planned;
      this.planned = null;
      return fail(code, message);
    }
    if (!this.handshakeDone && method !== "engine.hello") {
      return fail("handshake_required", "engine.hello must be the first request");
    }

    const answer = this.answers[method as MethodName] as ((params: unknown) => unknown) | undefined;
    if (answer === undefined) {
      return fail("unknown_method", `unknown method: ${method}`);
    }
    let result: unknown;
    try {
      // What travels is a copy, as over a wire: the client holds nothing of the engine's own.
      result = structuredClone(answer(params ?? null));
    } catch (error) {
      if (error instanceof Refusal) {
        return fail(error.code, error.message);
      }
      throw error;
    }
    const response = { v: 1, id, ok: true, result };
    const waiting = this.held.get(method as MethodName);
    if (waiting !== undefined) {
      return new Promise((resolve) => {
        waiting.push(() => {
          resolve(response);
        });
      });
    }
    return Promise.resolve(response);
  }

  subscribe(onEvent: (event: unknown) => void): Promise<() => void> {
    this.deliver = onEvent;
    return Promise.resolve(() => {
      this.deliver = null;
    });
  }

  // --- What the engine does -----------------------------------------------------------------

  /** Sends an event to the client, if it follows the topic of the event or the event has none. */
  private send<E extends EventName>(event: E, data: EventMap[E]): void {
    const topic = EVENT_TOPICS[event];
    if (this.quiet || (topic !== null && !this.topics.has(topic))) {
      return;
    }
    if (this.deliver !== null) {
      this.sent.push(event);
      this.deliver({ v: 1, event, data: structuredClone(data) });
    }
  }

  /** The numbers a request names, each once; a request that names too many is refused. */
  private named(ids: number[]): number[] {
    if (ids.length > LIMITS.many) {
      throw new Refusal("bad_request", "ids must name at most 1000 downloads");
    }
    return [...new Set(ids)];
  }

  /** One of the four commands that change the state of downloads, for those a request names. */
  private command(verb: Verb, ids: number[]): IdsResult {
    const result: IdsResult = { accepted: [], refused: [] };
    for (const id of this.named(ids)) {
      const row = this.rows.get(id);
      if (row === undefined) {
        result.refused.push({
          id,
          error: refusalOf("not_found", `there is no download ${String(id)}`),
        });
        continue;
      }
      const step = stepOf(verb, row);
      if (step === "refused") {
        const why = `download ${String(id)} ${restsIn(row.state)}`;
        result.refused.push({ id, error: refusalOf("conflict", why) });
        continue;
      }
      result.accepted.push(id);
      if (step === "nothing") {
        continue;
      }
      if (this.restsLater && AT_WORK.includes(row.state)) {
        this.resting.set(id, { state: step });
      } else if (step === "queued") {
        // A download that is put back in the line waits for nothing, and has failed in nothing.
        const queued: DownloadSummary = { ...row, state: "queued" };
        delete queued.error;
        delete queued.attention;
        this.rows.set(id, queued);
        this.send("download.updated", queued);
      } else {
        this.change(id, { state: step });
      }
    }
    return result;
  }

  /** `downloads.remove`, for the downloads a request names. */
  private removeMany(ids: number[], deleteFile: boolean): IdsResult {
    if (typeof deleteFile !== "boolean") {
      throw new Refusal("bad_request", "delete_file has to be said either way");
    }
    const result: IdsResult = { accepted: [], refused: [] };
    for (const id of this.named(ids)) {
      const row = this.rows.get(id);
      if (row === undefined) {
        result.refused.push({
          id,
          error: refusalOf("not_found", `there is no download ${String(id)}`),
        });
        continue;
      }
      if (deleteFile && row.state === "completed" && this.filesOfOthers.has(id)) {
        const why = `the file of download ${String(id)} is not the one the download left; nothing is deleted`;
        result.refused.push({ id, error: refusalOf("conflict", why) });
        continue;
      }
      result.accepted.push(id);
      if (this.restsLater && AT_WORK.includes(row.state)) {
        this.resting.set(id, { deleteFile });
      } else {
        this.removeWithItsFile(id, deleteFile);
      }
    }
    return result;
  }

  /** Takes a download off the record, and notes the file of a completed one that went with it. */
  private removeWithItsFile(id: number, deleteFile: boolean): void {
    if (deleteFile && this.rows.get(id)?.state === "completed") {
      this.deletedFiles.push(id);
    }
    this.remove(id);
  }

  private record(given: Partial<DownloadSummary>): DownloadSummary {
    const id = this.nextDownload;
    this.nextDownload += 1;
    const row: DownloadSummary = {
      url: `${SCHEME}://files.example/file-${String(id)}.bin`,
      folder: "D:/Downloads",
      state: "queued",
      downloaded_size: 0,
      priority: "normal",
      range_support: "unknown",
      integrity: "pending",
      added_at: 1_796_124_000_000 + id * 1000,
      ...given,
      id,
    };
    this.rows.set(id, row);
    return row;
  }

  /**
   * A window of a list, as the engine reads one (docs/api.md, section 1.9): the downloads in the
   * states asked for whose name or address holds the text, sorted by the key and then by their
   * numbers, a descending list being the ascending one read from its end.
   */
  private list(params: ListParams): ListResult {
    if (
      !Number.isInteger(params.length) ||
      params.length < 0 ||
      params.length > LIMITS.listWindow
    ) {
      throw new Refusal("bad_request", "length must be between 0 and 500");
    }
    const offset = params.offset ?? 0;
    if (!Number.isInteger(offset) || offset < 0) {
      throw new Refusal("bad_request", "offset must be a whole number that is not negative");
    }
    const text = params.text ?? "";
    if (new TextEncoder().encode(text).length > LIMITS.listTextBytes) {
      throw new Refusal("bad_request", "text must be at most 1024 bytes long");
    }
    const sort = params.sort ?? "added";
    const key = (row: DownloadSummary): number | string => {
      switch (sort) {
        case "added":
          return row.added_at;
        case "name":
          return (row.file_name ?? "").toLowerCase();
        case "size":
          // A size that is not known comes before every size that is.
          return row.total_size ?? -1;
        case "state":
          return row.state;
        case "completed":
          // A download that is not complete comes before every one that is.
          return row.completed_at ?? -1;
      }
    };
    const looked = text.toLowerCase();
    const matching = [...this.rows.values()]
      .filter((row) => params.states === undefined || params.states.includes(row.state))
      .filter(
        (row) =>
          looked === "" ||
          (row.file_name ?? "").toLowerCase().includes(looked) ||
          row.url.toLowerCase().includes(looked),
      )
      .sort((left, right) => {
        const [first, second] = [key(left), key(right)];
        if (first !== second) {
          return first < second ? -1 : 1;
        }
        return left.id - right.id;
      });
    if (params.order === "descending") {
      matching.reverse();
    }
    return { rows: matching.slice(offset, offset + params.length), matching: matching.length };
  }

  private counts(): DownloadCounts {
    const counts: DownloadCounts = {
      all: this.rows.size,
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
    };
    for (const row of this.rows.values()) {
      counts[row.state] += 1;
    }
    return counts;
  }
}

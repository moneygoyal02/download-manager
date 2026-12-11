// Messages as the wire tests of the Rust crate pin them, given the types that were generated for
// them (crates/ipc-protocol/tests/download_messages.rs and wire_format.rs).
//
// Nothing imports this file and no program contains it. The type checker reads it, and fails if a
// generated declaration and the wire disagree: a sample that the engine sends or takes has to be
// of its type, and what the engine refuses or never sends has to be refused by the type too (the
// last part of the file).

import type { EventEnvelope, EventMap, MethodMap } from "./index";
import type { Answer, DownloadSummary, ErrorBody, HistoryEntry, ProgressRow } from "./types";

type Params<M extends keyof MethodMap> = MethodMap[M]["params"];
type Result<M extends keyof MethodMap> = MethodMap[M]["result"];

// An address is any text to a type. The interface names no remote address, here as anywhere
// (`cargo xtask check-architecture`), so the samples stand for theirs with these.
declare const address: string;
declare const otherAddress: string;
declare const addressOfThePage: string;
declare const addressOfTheProxy: string;

const digest = "sha-256:abababababababababababababababababababababababababababababababab";

const plainRow = {
  id: 18,
  url: address,
  folder: "D:/Downloads",
  state: "queued",
  downloaded_size: 0,
  priority: "normal",
  range_support: "unknown",
  integrity: "pending",
  added_at: 1796124537000,
} satisfies DownloadSummary;

const fullRow = {
  id: 17,
  url: otherAddress,
  file_name: "ubuntu.iso",
  folder: "D:/Downloads",
  state: "needs_attention",
  total_size: 104857600,
  downloaded_size: 52428800,
  content_type: "application/x-iso9660-image",
  priority: "high",
  error: "url_expired",
  attention: "url_expired",
  range_support: "yes",
  integrity: "pending",
  added_at: 1796124537000,
  completed_at: 1796124999000,
  next_retry_at: 1796124600000,
} satisfies DownloadSummary;

const answers = [
  { kind: "try_again" },
  { kind: "credentials", user: "me", password: "secret" },
  { kind: "rename" },
  { kind: "overwrite" },
  { kind: "skip" },
  { kind: "start_over" },
  { kind: "allow_private" },
  { kind: "keep_anyway" },
] satisfies Answer[];

// What an entry of the history says beside the moment and the kind, for each kind that says
// more than a change of state does.
const historyOfEachKind = [
  { at: 5, kind: "taken_up", bytes: 41943040 },
  { at: 5, kind: "started_over", error: "source_changed" },
  // Begun again because the user said so: no failure was the reason.
  { at: 5, kind: "started_over" },
  { at: 5, kind: "answered", attention: "digest_mismatch", answer: "keep_anyway" },
  { at: 5, kind: "new_address" },
  { at: 5, kind: "verified", integrity: "mismatch" },
  // What the engine noted: the kind, and the word of the note.
  { at: 5, kind: "noted", note: "server_digest_of_a_part" },
  { at: 5, kind: "noted", note: "proxy_search_not_followed" },
] satisfies HistoryEntry[];

/** What a client asks. */
export const requests = {
  probe: { url: address } satisfies Params<"downloads.probe">,
  addAlone: { url: address } satisfies Params<"downloads.add">,
  addWithEverything: {
    url: address,
    options: {
      folder: "D:/Downloads",
      file_name: "my.iso",
      digest,
      conflict_policy: "rename",
      referrer: addressOfThePage,
      size_cap: 209715200,
      max_connections: 4,
      priority: "high",
      credentials: { user: "me", password: "secret" },
      start_paused: true,
      again: true,
    },
  } satisfies Params<"downloads.add">,
  batch: {
    urls: [address, otherAddress],
    options: { folder: "D:/Downloads", start_paused: true },
    check_only: true,
  } satisfies Params<"downloads.add_batch">,
  // The counts take no parameters: the field of a request is left out.
  counts: null satisfies Params<"downloads.counts">,
  listWindowAlone: { length: 50 } satisfies Params<"downloads.list">,
  listWithEverything: {
    states: ["downloading", "paused"],
    text: "ubuntu",
    sort: "size",
    order: "descending",
    offset: 1500,
    length: 500,
  } satisfies Params<"downloads.list">,
  get: { id: 17 } satisfies Params<"downloads.get">,
  getWithHistory: { id: 17, history: 200 } satisfies Params<"downloads.get">,
  start: { ids: [17, 18, 9007199254740991] } satisfies Params<"downloads.start">,
  pause: { ids: [17] } satisfies Params<"downloads.pause">,
  resume: { ids: [17] } satisfies Params<"downloads.resume">,
  stop: { ids: [17] } satisfies Params<"downloads.stop">,
  remove: { ids: [17, 18], delete_file: false } satisfies Params<"downloads.remove">,
  update: {
    id: 17,
    priority: "low",
    max_connections: 2,
    conflict_policy: "overwrite",
    digest: "sha-256:00",
    file_name: "b.iso",
    folder: "E:/Other",
  } satisfies Params<"downloads.update">,
  updateThatTakesAway: {
    id: 17,
    priority: "high",
    clear: ["max_connections", "digest", "file_name"],
  } satisfies Params<"downloads.update">,
  resolve: answers.map((answer) => ({ id: 17, answer })) satisfies Params<"downloads.resolve">[],
  refreshUrl: {
    id: 17,
    url: otherAddress,
  } satisfies Params<"downloads.refresh_url">,
  computeDigest: { id: 17 } satisfies Params<"downloads.compute_digest">,
  setMode: { mode: "economy" } satisfies Params<"engine.set_mode">,
  shutdown: { mode: "pause_all" } satisfies Params<"engine.shutdown">,
  settingsOfTheWindow: { general: { theme: "dark" } } satisfies Params<"settings.set">,
  settingsOfTheEngine: {
    engine: {
      mode: "economy",
      download_folder: "D:/Downloads",
      // The user and the password of the proxy go with the proxy. No answer carries them back.
      proxy: {
        kind: "named",
        address: addressOfTheProxy,
        exceptions: "localhost, .example.org",
        credentials: { user: "me", password: "secret" },
      },
      changed_source: "ask",
      max_active_downloads: 2,
      max_connections_per_download: 4,
      history: { days: 7, entries: 500 },
    },
  } satisfies Params<"settings.set">,
  settingsOfAProxyAlone: {
    engine: { proxy: { kind: "named", address: addressOfTheProxy } },
  } satisfies Params<"settings.set">,
  settingsThatFollowTheSystem: {
    engine: { proxy: { kind: "system" } },
  } satisfies Params<"settings.set">,
  settingsThatTakeAway: {
    engine: {
      proxy: { kind: "none" },
      clear: [
        "download_folder",
        "max_active_downloads",
        "max_connections_per_download",
        "proxy_credentials",
      ],
    },
  } satisfies Params<"settings.set">,
  // What the interface remembers of its list: any part of it, and a list of no columns to
  // remember none.
  settingsOfTheInterface: {
    interface: {
      columns: [
        { id: "name", width: 40, shown: true },
        { id: "address", width: 2000, shown: false },
      ],
      sort: "size",
      order: "ascending",
    },
  } satisfies Params<"settings.set">,
  settingsThatForgetTheColumns: {
    interface: { columns: [] },
  } satisfies Params<"settings.set">,
  subscribe: {
    topics: ["settings", "downloads", "progress"],
  } satisfies Params<"events.subscribe">,
};

const alreadyOnRecord = {
  code: "conflict",
  message: "the address is on record already, as download 17",
  retryable: false,
  download: 17,
} satisfies ErrorBody;

const notFound = {
  code: "not_found",
  message: "there is no download 18",
  retryable: false,
} satisfies ErrorBody;

const folders = {
  data_dir: "D",
  logs_dir: "L",
  cache_dir: "C",
  database_file: "F",
};

/** What the engine answers. */
export const results = {
  // An engine that runs no downloads has no mode to tell, and leaves the field out.
  infoWithoutDownloads: {
    engine_version: "0.1.0",
    protocol: 1,
    capabilities: ["settings"],
    schema_version: 1,
    paths: folders,
  } satisfies Result<"engine.info">,
  // One that runs them says which mode it is in, lists the capability, and says whether the
  // user and the password of a download are kept for its next run.
  info: {
    engine_version: "0.1.0",
    protocol: 1,
    capabilities: ["settings", "downloads"],
    schema_version: 1,
    paths: folders,
    mode: "economy",
    credentials_kept: true,
  } satisfies Result<"engine.info">,
  // One that found its database damaged at its start says where it moved it, for as long as it
  // runs. One whose database was in order leaves the field out.
  infoAfterADamagedDatabase: {
    engine_version: "0.1.0",
    protocol: 1,
    capabilities: ["settings", "downloads"],
    schema_version: 1,
    paths: folders,
    mode: "economy",
    credentials_kept: false,
    database_moved_aside: "D/records.sqlite3.damaged-1796672400",
  } satisfies Result<"engine.info">,
  // One whose host asked the system for the folder of the user's downloads says it among its
  // paths, as a proposal.
  infoWithTheFolderForDownloads: {
    engine_version: "0.1.0",
    protocol: 1,
    capabilities: ["settings", "downloads"],
    schema_version: 1,
    paths: { ...folders, downloads_dir: "U/Downloads" },
    mode: "economy",
    credentials_kept: true,
  } satisfies Result<"engine.info">,
  probe: {
    file_name: "file.iso",
    hides_an_executable: false,
    total_size: 104857600,
    content_type: "application/x-iso9660-image",
    claims_ranges: true,
    range_support: "yes",
    final_url: otherAddress,
    redirects: 1,
  } satisfies Result<"downloads.probe">,
  probeOfASilentServer: {
    file_name: "download",
    hides_an_executable: false,
    claims_ranges: false,
    range_support: "unknown",
    final_url: address,
    redirects: 0,
  } satisfies Result<"downloads.probe">,
  add: plainRow satisfies Result<"downloads.add">,
  batch: {
    items: [
      { outcome: "added", download: plainRow },
      { outcome: "accepted" },
      { outcome: "refused", error: alreadyOnRecord },
    ],
  } satisfies Result<"downloads.add_batch">,
  list: { rows: [fullRow, plainRow], matching: 100000 } satisfies Result<"downloads.list">,
  // Every state has its number, and the numbers add up to the one of all.
  counts: {
    all: 66,
    queued: 1,
    connecting: 2,
    downloading: 3,
    waiting_retry: 4,
    needs_attention: 5,
    paused: 6,
    stopped: 7,
    verifying: 8,
    processing: 9,
    completed: 10,
    failed: 11,
  } satisfies Result<"downloads.counts">,
  getOfAPlainDownload: {
    download: plainRow,
    parts: [],
    history: [{ at: 1796124537000, kind: "added" }],
    identity: "none",
    generation: 0,
    retry_count: 0,
    conflict_policy: "ask",
    private_allowed: false,
    credentials_stored: false,
    runs_when_opened: false,
    hides_an_executable: false,
  } satisfies Result<"downloads.get">,
  get: {
    download: fullRow,
    parts: [
      { start: 0, length: 41943040 },
      { start: 83886080, length: 10485760 },
    ],
    history: [
      { at: 1796124537000, kind: "added" },
      { at: 1796124538000, kind: "state", state: "downloading" },
      {
        at: 1796124590000,
        kind: "state",
        state: "needs_attention",
        error: "url_expired",
        attention: "url_expired",
      },
    ],
    error_detail: "the address answered 403 after data had arrived",
    final_url: otherAddress,
    referrer: addressOfThePage,
    partial_path: "D:/Downloads/ubuntu.iso.dlmpart",
    identity: "strong",
    generation: 1,
    retry_count: 2,
    max_connections: 4,
    conflict_policy: "rename",
    size_cap: 209715200,
    reference_digest: { digest, origin: "checksum_text" },
    computed_digest: digest,
    private_allowed: true,
    // That a user and a password are stored is said; what they are has no field.
    credentials_stored: true,
    // What the engine's list of endings says of the name of the file.
    runs_when_opened: true,
    hides_an_executable: true,
  } satisfies Result<"downloads.get">,
  getOfADownloadWithMoreToSay: {
    download: plainRow,
    parts: [],
    history: historyOfEachKind,
    identity: "none",
    generation: 1,
    retry_count: 0,
    conflict_policy: "ask",
    private_allowed: false,
    credentials_stored: false,
    runs_when_opened: false,
    hides_an_executable: false,
  } satisfies Result<"downloads.get">,
  pause: {
    accepted: [17, 19],
    refused: [{ id: 18, error: notFound }],
  } satisfies Result<"downloads.pause">,
  remove: { accepted: [17], refused: [] } satisfies Result<"downloads.remove">,
  update: fullRow satisfies Result<"downloads.update">,
  resolve: fullRow satisfies Result<"downloads.resolve">,
  refreshUrl: fullRow satisfies Result<"downloads.refresh_url">,
  computeDigest: { id: 17, digest } satisfies Result<"downloads.compute_digest">,
  setMode: { mode: "economy" } satisfies Result<"engine.set_mode">,
  shutdown: { mode: "when_idle" } satisfies Result<"engine.shutdown">,
  // An engine that runs no downloads has no settings of one, and leaves the field out.
  settingsWithoutDownloads: {
    general: { theme: "system", close_button: "tray" },
  } satisfies Result<"settings.get">,
  // One that runs them says each as it is in force. What a user may have none of is left out.
  settings: {
    general: { theme: "system", close_button: "tray" },
    engine: {
      mode: "balanced",
      proxy: { kind: "system" },
      changed_source: "start_over",
      history: { days: 30, entries: 10000 },
      snapshots: true,
    },
  } satisfies Result<"settings.get">,
  settingsWithEverything: {
    general: { theme: "dark", close_button: "quit" },
    engine: {
      mode: "economy",
      download_folder: "D:/Downloads",
      // That a user and a password are stored is said; what they are has no field.
      proxy: {
        kind: "named",
        address: addressOfTheProxy,
        exceptions: "localhost, .example.org",
        credentials_stored: true,
      },
      changed_source: "ask",
      max_active_downloads: 2,
      max_connections_per_download: 4,
      history: { days: 7, entries: 500 },
      snapshots: false,
    },
  } satisfies Result<"settings.set">,
  settingsWithoutAProxy: {
    general: { theme: "light", close_button: "tray" },
    engine: {
      mode: "performance",
      proxy: { kind: "none" },
      changed_source: "start_over",
      history: { days: 3650, entries: 0 },
      snapshots: true,
    },
  } satisfies Result<"settings.set">,
  // What the interface remembers is said where it remembers something, each part by itself.
  settingsWithWhatTheInterfaceRemembers: {
    general: { theme: "system", close_button: "tray" },
    engine: {
      mode: "balanced",
      proxy: { kind: "system" },
      changed_source: "start_over",
      history: { days: 30, entries: 10000 },
      snapshots: true,
    },
    interface: {
      columns: [
        { id: "name", width: 320, shown: true },
        { id: "size", width: 96, shown: true },
        { id: "time_left", width: 80, shown: false },
      ],
      sort: "completed",
      order: "descending",
    },
  } satisfies Result<"settings.get">,
  settingsWithASortRemembered: {
    general: { theme: "system", close_button: "tray" },
    interface: { sort: "name" },
  } satisfies Result<"settings.set">,
};

/** What the engine sends without being asked. */
export const events = [
  { v: 1, event: "download.added", data: plainRow },
  { v: 1, event: "download.updated", data: fullRow },
  { v: 1, event: "download.removed", data: fullRow },
  {
    v: 1,
    event: "download.progress",
    data: {
      t: 1796124537000,
      rows: [
        [17, 104857600, 5242880, 4],
        [18, 2097152, 0, 1],
      ],
    },
  },
  {
    v: 1,
    event: "attention.required",
    data: { id: 17, kind: "file_exists", answers: ["rename", "overwrite", "skip"] },
  },
  { v: 1, event: "engine.mode_changed", data: { mode: "economy" } },
  {
    v: 1,
    event: "engine.database_moved_aside",
    data: { path: "D/records.sqlite3.damaged-1796672400" },
  },
  { v: 1, event: "settings.changed", data: results.settings },
  { v: 1, event: "settings.changed", data: results.settingsWithoutDownloads },
  { v: 1, event: "settings.changed", data: results.settingsWithWhatTheInterfaceRemembers },
  // Sent under no topic, to a session that did not read its events as fast as they came.
  { v: 1, event: "events.lost", data: { count: 4096 } },
] satisfies EventEnvelope[];

type Counts = Result<"downloads.counts">;
type Detail = Result<"downloads.get">;
type Get = Params<"downloads.get">;
type Info = Result<"engine.info">;
type List = Params<"downloads.list">;
type Remove = Params<"downloads.remove">;
type Update = Params<"downloads.update">;
type SetMode = Params<"engine.set_mode">;
type SettingsSaid = Result<"settings.get">;
type SettingsToSet = Params<"settings.set">;

/** Whether a value of the type `Sample` is one the type `Type` takes. */
type Takes<Type, Sample> = [Sample] extends [Type] ? true : false;
/** Compiles only where the verdict is that the type takes the sample. */
type Taken<Verdict extends true> = Verdict;
/** Compiles only where the verdict is that the type refuses the sample. */
type Refused<Verdict extends false> = Verdict;

/** The verdicts are verdicts: a sample of each type is taken, so a refusal below means something. */
export type OnTheWire = [
  Taken<Takes<DownloadSummary, typeof plainRow>>,
  Taken<Takes<Remove, { ids: number[]; delete_file: boolean }>>,
  Taken<Takes<List, { length: number; text: string }>>,
  Taken<Takes<Update, { id: number; digest: string; clear: ["file_name"] }>>,
  Taken<Takes<ProgressRow, [number, number, number, number]>>,
  Taken<Takes<Get, { id: number }>>,
  Taken<Takes<Answer, { kind: "credentials"; user: string; password: string }>>,
  Taken<Takes<SetMode, { mode: "economy" }>>,
  Taken<Takes<Info, typeof results.info>>,
  Taken<Takes<Info, typeof results.infoAfterADamagedDatabase>>,
  Taken<
    Takes<HistoryEntry, { at: number; kind: "answered"; attention: "file_exists"; answer: "skip" }>
  >,
  Taken<Takes<SettingsSaid, typeof results.settings>>,
  Taken<Takes<SettingsSaid, typeof results.settingsWithoutDownloads>>,
  Taken<Takes<SettingsToSet, { engine: { proxy: { kind: "named"; address: string } } }>>,
  Taken<Takes<SettingsToSet, { engine: { history: { days: number; entries: number } } }>>,
  Taken<Takes<SettingsToSet, { engine: { clear: ["proxy_credentials"] } }>>,
  Taken<Takes<SettingsToSet, { engine: { snapshots: boolean } }>>,
  Taken<Takes<Counts, typeof results.counts>>,
  Taken<Takes<Detail, typeof results.get>>,
  Taken<Takes<Info, typeof results.infoWithTheFolderForDownloads>>,
  Taken<Takes<HistoryEntry, { at: number; kind: "noted"; note: "volume_cannot_sync" }>>,
  Taken<Takes<SettingsSaid, typeof results.settingsWithWhatTheInterfaceRemembers>>,
  Taken<Takes<SettingsToSet, { interface: { sort: "name"; order: "descending" } }>>,
  Taken<
    Takes<
      SettingsToSet,
      { interface: { columns: [{ id: "speed"; width: number; shown: boolean }] } }
    >
  >,
];

/** What the engine refuses or never sends, and the declarations do not let pass. */
export type NotOnTheWire = [
  // A field the engine has nothing to say for is left out. It is never null.
  Refused<Takes<DownloadSummary, typeof plainRow & { total_size: null }>>,
  // Whether a completed file goes too has to be said.
  Refused<Takes<Remove, { ids: number[] }>>,
  // A window has a length.
  Refused<Takes<List, { text: string }>>,
  // `null` takes nothing away: what a download is to be without is named.
  Refused<Takes<Update, { id: number; digest: null }>>,
  // A priority cannot be taken away.
  Refused<Takes<Update, { id: number; clear: ["priority"] }>>,
  // A row of progress is four numbers.
  Refused<Takes<ProgressRow, [number, number, number]>>,
  // A number of the protocol is a number, exact up to 2^53 - 1, and no bigint.
  Refused<Takes<Get, { id: bigint }>>,
  // Credentials are a user and a password.
  Refused<Takes<Answer, { kind: "credentials"; user: string }>>,
  // The answers are those of the vocabulary.
  Refused<Takes<Answer, { kind: "ignore" }>>,
  // A mode is one of three.
  Refused<Takes<SetMode, { mode: "turbo" }>>,
  // An engine without a mode says none. It does not say null.
  Refused<Takes<Info, typeof results.infoWithoutDownloads & { mode: null }>>,
  // A capability is one the protocol names.
  Refused<Takes<Info, Omit<typeof results.info, "capabilities"> & { capabilities: ["queues"] }>>,
  // An engine whose database was in order says nothing of one that was moved aside. It does not
  // say null.
  Refused<Takes<Info, typeof results.info & { database_moved_aside: null }>>,
  // The history holds words of the vocabulary and numbers: an answer is one the protocol names,
  // the kinds are those it lists, and what a download held is a number and no text.
  Refused<
    Takes<
      HistoryEntry,
      { at: number; kind: "answered"; attention: "file_exists"; answer: "ignore" }
    >
  >,
  Refused<Takes<HistoryEntry, { at: number; kind: "renamed" }>>,
  Refused<Takes<HistoryEntry, { at: number; kind: "taken_up"; bytes: string }>>,
  // What an entry has nothing to say for is left out. It is never null.
  Refused<Takes<HistoryEntry, { at: number; kind: "new_address"; bytes: null }>>,
  // An engine that runs no downloads says no settings of one. It does not say null.
  Refused<Takes<SettingsSaid, typeof results.settingsWithoutDownloads & { engine: null }>>,
  // The settings of an engine say each of them: the way of the connections is not left out.
  Refused<
    Takes<
      SettingsSaid,
      typeof results.settingsWithoutDownloads & {
        engine: Omit<typeof results.settings.engine, "proxy">;
      }
    >
  >,
  // What is said of a proxy that is named: its address, its list, and whether a sign-in is
  // stored. That is a yes or a no, and never the sign-in.
  Refused<
    Takes<
      SettingsSaid,
      typeof results.settingsWithoutDownloads & {
        engine: Omit<typeof results.settings.engine, "proxy"> & {
          proxy: { kind: "named"; address: string; exceptions: string; credentials_stored: string };
        };
      }
    >
  >,
  // The ways of the connections are three, and a proxy that is named names its address.
  Refused<Takes<SettingsToSet, { engine: { proxy: { kind: "script" } } }>>,
  Refused<Takes<SettingsToSet, { engine: { proxy: { kind: "named" } } }>>,
  // `null` takes nothing away: what the engine is to be without is named.
  Refused<Takes<SettingsToSet, { engine: { download_folder: null } }>>,
  // A mode cannot be taken away, and is one of three.
  Refused<Takes<SettingsToSet, { engine: { clear: ["mode"] } }>>,
  Refused<Takes<SettingsToSet, { engine: { mode: "turbo" } }>>,
  // How much of the history is kept is an age and a count, both.
  Refused<Takes<SettingsToSet, { engine: { history: { days: number } } }>>,
  // Whether snapshots are made is a yes or a no: said by the settings of every engine that runs
  // downloads, and set by no other word.
  Refused<
    Takes<
      SettingsSaid,
      typeof results.settingsWithoutDownloads & {
        engine: Omit<typeof results.settings.engine, "snapshots">;
      }
    >
  >,
  Refused<Takes<SettingsToSet, { engine: { snapshots: "daily" } }>>,
  // A user and a password are both, here as for a server.
  Refused<
    Takes<
      SettingsToSet,
      { engine: { proxy: { kind: "named"; address: string; credentials: { user: string } } } }
    >
  >,
  // The counts say every state: none is left out, and a count is a number.
  Refused<Takes<Counts, Omit<typeof results.counts, "processing">>>,
  Refused<Takes<Counts, Omit<typeof results.counts, "all"> & { all: string }>>,
  // The detail says both words about the name of its file, each a yes or a no.
  Refused<Takes<Detail, Omit<typeof results.get, "runs_when_opened">>>,
  Refused<
    Takes<Detail, Omit<typeof results.get, "hides_an_executable"> & { hides_an_executable: null }>
  >,
  // An engine that was not told the folder for downloads says none. It does not say null.
  Refused<
    Takes<
      Info,
      Omit<typeof results.info, "paths"> & { paths: typeof folders & { downloads_dir: null } }
    >
  >,
  // A note is a word of the vocabulary, and an entry that has none to say leaves it out.
  Refused<Takes<HistoryEntry, { at: number; kind: "noted"; note: "anything" }>>,
  Refused<Takes<HistoryEntry, { at: number; kind: "added"; note: null }>>,
  // A column the interface remembers is one the protocol names, with a width and with whether
  // it is shown; what the list is sorted by is a key a list can be sorted by.
  Refused<
    Takes<
      SettingsToSet,
      { interface: { columns: [{ id: "thumbnail"; width: number; shown: boolean }] } }
    >
  >,
  Refused<Takes<SettingsToSet, { interface: { columns: [{ id: "name"; width: number }] } }>>,
  Refused<Takes<SettingsToSet, { interface: { sort: "speed" } }>>,
  // `null` forgets nothing: a list of no columns does.
  Refused<Takes<SettingsToSet, { interface: { columns: null } }>>,
  // What the interface remembers is left out while it remembers nothing. It is never null.
  Refused<Takes<SettingsSaid, typeof results.settings & { interface: null }>>,
  // How many events were lost is a number.
  Refused<Takes<EventMap["events.lost"], { count: string }>>,
];

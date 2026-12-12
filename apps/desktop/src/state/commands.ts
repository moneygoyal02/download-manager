import type { AttentionKind, DownloadState, DownloadSummary } from "@dlm/protocol";

import { GROUP_STATES, type GroupId } from "./groups";

/** The commands that change where a download is in its life. */
export const STATE_COMMANDS = ["start", "pause", "resume", "stop"] as const;
export type StateCommand = (typeof STATE_COMMANDS)[number];

/** Everything a download can be told through the list. */
export type Command = StateCommand | "remove";

const AT_WORK: readonly DownloadState[] = [
  "connecting",
  "downloading",
  "waiting_retry",
  "verifying",
];

/**
 * The states in which a command does something to a download, by the table of docs/api.md,
 * section 1.9. In every other state the engine does nothing, because the download is where the
 * command leads already, or refuses. The engine decides; this is what the page offers.
 */
export const DOES_SOMETHING: { readonly [C in StateCommand]: readonly DownloadState[] } = {
  start: ["paused", "stopped", "failed", "needs_attention"],
  resume: ["paused"],
  pause: [...AT_WORK, "queued"],
  stop: [...AT_WORK, "queued", "paused"],
};

/**
 * What a download that waits for the user can wait for and still be started: the kinds of wait
 * that "try again" answers.
 */
const STARTED_FROM_A_WAIT: ReadonlySet<AttentionKind> = new Set([
  "url_expired",
  "disk_full",
  "proxy_setting",
]);

/** What of a row says whether a command does something to its download. */
export type Commanded = Pick<DownloadSummary, "state" | "attention">;

/** Whether a command does something to a download, as its row says the download is. */
export function doesSomething(command: Command, row: Commanded): boolean {
  if (command === "remove") {
    return true;
  }
  if (!DOES_SOMETHING[command].includes(row.state)) {
    return false;
  }
  if (command === "start" && row.state === "needs_attention") {
    return row.attention !== undefined && STARTED_FROM_A_WAIT.has(row.attention);
  }
  return true;
}

/**
 * The states a command is asked for when it is for everything a group of the list holds: the
 * states of the group in which the command does something. `null`: every state, which a list is
 * asked for by naming none. A list of no states holds nothing, and so does the command.
 */
export function statesFor(command: Command, group: GroupId): DownloadState[] | null {
  const ofTheGroup = GROUP_STATES[group];
  if (command === "remove") {
    return ofTheGroup === null ? null : [...ofTheGroup];
  }
  const ofTheCommand = DOES_SOMETHING[command];
  return ofTheGroup === null
    ? [...ofTheCommand]
    : ofTheCommand.filter((state) => ofTheGroup.includes(state));
}

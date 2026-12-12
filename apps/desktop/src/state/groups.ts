import type { DownloadCounts, DownloadState } from "@dlm/protocol";

/**
 * The groups beside the list: sets of states (docs/phase-5b-plan.md, section 4.2). Every state
 * is in one group besides `all`, so the counts of those six add up to the count of all.
 */
export type GroupId =
  "all" | "at_work" | "waiting" | "paused" | "waits_for_you" | "failed" | "completed";

/** The groups in the order they are shown in. */
export const GROUPS: readonly GroupId[] = [
  "all",
  "at_work",
  "waiting",
  "paused",
  "waits_for_you",
  "failed",
  "completed",
];

/** The states of each group. `null`: every state, which a list is asked for by naming none. */
export const GROUP_STATES: { readonly [G in GroupId]: readonly DownloadState[] | null } = {
  all: null,
  // `processing` is entered by no download yet; a later phase gives it something to do.
  at_work: ["connecting", "downloading", "waiting_retry", "verifying", "processing"],
  waiting: ["queued"],
  paused: ["paused", "stopped"],
  waits_for_you: ["needs_attention"],
  failed: ["failed"],
  completed: ["completed"],
};

/** How many downloads a group holds, by the counts the engine gave. */
export function countOf(group: GroupId, counts: DownloadCounts): number {
  const states = GROUP_STATES[group];
  if (states === null) {
    return counts.all;
  }
  let count = 0;
  for (const state of states) {
    count += counts[state];
  }
  return count;
}

const AT_WORK: ReadonlySet<DownloadState> = new Set(GROUP_STATES.at_work);

/**
 * Whether a download in this state is at work. Only then do its numbers change faster than its
 * record: a row shows the numbers the engine sends for it while it is at work, and those of its
 * record otherwise.
 */
export function isAtWork(state: DownloadState): boolean {
  return AT_WORK.has(state);
}

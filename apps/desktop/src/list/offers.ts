import type { DownloadCounts, DownloadSummary } from "@dlm/protocol";

import type { Everything, Outcome } from "../state/commandRunner";
import { doesSomething, statesFor, STATE_COMMANDS, type StateCommand } from "../state/commands";
import { formatCount } from "../state/format";
import { nameOf } from "../state/names";
import type { Targets } from "../state/selectionStore";
import { strings } from "../strings";

/** Everything the list offers to do with downloads. */
export const ACTIONS = [
  "start",
  "pause",
  "resume",
  "stop",
  "remove",
  "copy",
  "clear_completed",
] as const;
export type Action = (typeof ACTIONS)[number];

/** The commands that have a button of their own in the toolbar, in its order. */
export const BAR_ACTIONS: readonly Action[] = ["start", "pause", "resume", "stop", "remove"];

/** The commands behind the last button of the toolbar. */
export const MORE_ACTIONS: readonly (Action | null)[] = ["copy", "clear_completed"];

/** The commands of the menu of a row. `null`: a line between two groups. */
export const ROW_ACTIONS: readonly (Action | null)[] = [
  "start",
  "pause",
  "resume",
  "stop",
  null,
  "remove",
  null,
  "copy",
];

/** Whether something is offered, and why not where it is not. */
export interface Offer {
  readonly offered: boolean;
  readonly why: string | null;
}

/** What decides whether a command is offered. */
export interface Circumstances {
  /** What a command would be for. */
  readonly targets: Targets;
  /** A command is being carried out. */
  readonly busy: boolean;
  /** The counts of the states, as the engine last gave them. */
  readonly counts: DownloadCounts | null;
  /** The part of the list that is shown: its group and the text that is looked for. */
  readonly listed: Everything;
  /** How many downloads that part holds, as the engine last said. */
  readonly matching: number | null;
}

const OFFERED: Offer = { offered: true, why: null };

function notOffered(why: string): Offer {
  return { offered: false, why };
}

export function isStateCommand(action: Action): action is StateCommand {
  return (STATE_COMMANDS as readonly string[]).includes(action);
}

/** "1 download", "12 downloads", "1,200 downloads". */
export function downloadsOf(count: number): string {
  return strings.counted.downloads(count, formatCount(count));
}

/**
 * Whether a command is offered, by what it would be for (docs/phase-5b-plan.md, section 4.4):
 * what the state of the selection allows, by the table of the protocol, and where it is not
 * offered, why. The engine decides what a command does; this decides what the page offers.
 */
export function offerOf(action: Action, given: Circumstances): Offer {
  if (given.busy) {
    return notOffered(strings.commands.busy);
  }
  if (action === "clear_completed") {
    // Offered until the engine has counted: it says how many it is for before it does anything.
    return given.counts !== null && given.counts.completed === 0
      ? notOffered(strings.commands.nothingCompleted)
      : OFFERED;
  }
  const label = strings.commands.labels[action];
  const { targets } = given;
  switch (targets.kind) {
    case "none":
      return notOffered(strings.commands.nothingSelected);
    case "everything":
      if (given.matching === 0) {
        return notOffered(strings.commands.nothingListed);
      }
      if (action === "copy") {
        return notOffered(strings.commands.copyNotForEverything);
      }
      if (isStateCommand(action) && given.counts !== null && given.listed.text === "") {
        // Without a text the part is a group, and the engine has counted its states.
        const counts = given.counts;
        const states = statesFor(action, given.listed.group) ?? [];
        if (states.every((state) => counts[state] === 0)) {
          return notOffered(strings.commands.doesNothingHere(label));
        }
      }
      return OFFERED;
    case "some": {
      if (!isStateCommand(action) || targets.rows.some((row) => doesSomething(action, row))) {
        return OFFERED;
      }
      const [only] = targets.rows;
      if (targets.rows.length === 1 && only !== undefined) {
        const why = strings.commands.doesNothingForOne(label, strings.commands.how[only.state]);
        // Resuming is for what was paused: what was stopped or has failed is started.
        const hint =
          action === "resume" && (only.state === "stopped" || only.state === "failed")
            ? ` ${strings.commands.startInstead}`
            : "";
        return notOffered(why + hint);
      }
      return notOffered(
        strings.commands.doesNothingForSeveral(label, formatCount(targets.rows.length)),
      );
    }
  }
}

/** Every command with whether it is offered. */
export function offersOf(given: Circumstances): { readonly [A in Action]: Offer } {
  return {
    start: offerOf("start", given),
    pause: offerOf("pause", given),
    resume: offerOf("resume", given),
    stop: offerOf("stop", given),
    remove: offerOf("remove", given),
    copy: offerOf("copy", given),
    clear_completed: offerOf("clear_completed", given),
  };
}

/** What is shown of a command that left downloads alone, or could not be carried out. */
export interface Notice {
  readonly heading: string;
  readonly lines: readonly string[];
}

/** How many lines of single downloads a notice holds. The others are counted. */
export const NOTICE_LINES = 5;

/**
 * What is shown of a command that did not do all it was asked: the downloads it left alone,
 * each with the reason, and why it stopped where it did. Nothing for a command that did
 * everything.
 *
 * The engine gives its reasons in words for a log, with the number of the download. Where the
 * page knows the download it says its name and, for a command the state did not allow, how the
 * download is; otherwise it shows the engine's own words.
 */
export function noticeOf(
  outcome: Outcome,
  rowOf: (id: number) => DownloadSummary | undefined,
): Notice | null {
  if (outcome.failure === null && outcome.refused === 0) {
    return null;
  }
  const label = strings.commands.labels[outcome.command];
  const asked = outcome.accepted + outcome.refused;
  const leftHeading =
    outcome.accepted === 0
      ? strings.commands.leftAll(label, downloadsOf(outcome.refused))
      : strings.commands.left(label, formatCount(outcome.refused), downloadsOf(asked));

  const lines: string[] = [];
  // Downloads that were left alone for the state they are in, by that state.
  const byHow = new Map<string, string[]>();
  const single: string[] = [];
  for (const { id, error } of outcome.reasons) {
    const row = rowOf(id);
    const name = row === undefined ? undefined : nameOf(row);
    if (error.code === "not_found") {
      single.push(
        name === undefined
          ? error.message
          : strings.commands.leftAs(name, strings.commands.notFound),
      );
    } else if (error.code === "conflict" && outcome.command !== "remove" && row !== undefined) {
      const how = strings.commands.how[row.state];
      byHow.set(how, [...(byHow.get(how) ?? []), nameOf(row)]);
    } else {
      single.push(
        name === undefined ? error.message : strings.commands.leftBecause(name, error.message),
      );
    }
  }
  let shown = 0;
  for (const [how, names] of byHow) {
    const [only] = names;
    lines.push(
      names.length === 1 && only !== undefined
        ? strings.commands.leftAs(only, how)
        : strings.commands.leftSeveralAs(downloadsOf(names.length), how),
    );
    shown += names.length;
  }
  for (const line of single.slice(0, NOTICE_LINES)) {
    lines.push(line);
    shown += 1;
  }
  if (outcome.refused > shown) {
    lines.push(strings.commands.leftMore(downloadsOf(outcome.refused - shown)));
  }

  if (outcome.failure === null) {
    return { heading: leftHeading, lines };
  }
  const heading =
    outcome.accepted > 0
      ? strings.commands.failedOnTheWay(label, downloadsOf(outcome.accepted), outcome.failure)
      : strings.commands.failed(label, outcome.failure);
  return { heading, lines: outcome.refused === 0 ? [] : [leftHeading, ...lines] };
}

/** What is said of a command to whoever listens and does not look. */
export function saidOf(outcome: Outcome): string {
  const label = strings.commands.labels[outcome.command];
  if (outcome.failure !== null) {
    return outcome.accepted > 0
      ? strings.commands.failedOnTheWay(label, downloadsOf(outcome.accepted), outcome.failure)
      : strings.commands.failed(label, outcome.failure);
  }
  return outcome.refused === 0
    ? strings.commands.done(label, downloadsOf(outcome.accepted))
    : strings.commands.doneAndLeft(
        label,
        downloadsOf(outcome.accepted),
        downloadsOf(outcome.refused),
      );
}

import type { DownloadSummary } from "@dlm/protocol";
import { useMemo, useRef, useState } from "react";
import { useStore } from "zustand";

import type { Clipboard } from "../bridge/clipboard";
import type { Everything, Outcome } from "../state/commandRunner";
import type { StateCommand } from "../state/commands";
import type { DownloadsData } from "../state/downloadsData";
import { formatCount } from "../state/format";
import { targetsOf } from "../state/selectionStore";
import { strings } from "../strings";
import {
  isStateCommand,
  noticeOf,
  offersOf,
  saidOf,
  type Action,
  type Notice,
  type Offer,
} from "./offers";

/**
 * What the user is asked before a command is carried out: a command for everything that is
 * listed says first how many downloads it is for, and a removal asks whether files go with it.
 * A count that is `null` is being asked of the engine.
 */
export type Asked =
  | {
      readonly kind: "everything";
      readonly command: StateCommand;
      readonly of: Everything;
      readonly count: number | null;
    }
  | { readonly kind: "remove"; readonly rows: readonly DownloadSummary[] }
  | {
      readonly kind: "remove_everything";
      readonly of: Everything;
      readonly count: number | null;
      /** How many of them are complete: those whose files a removal can delete. */
      readonly completed: number | null;
    }
  | { readonly kind: "clear_completed"; readonly count: number | null };

/** The completed downloads, all of them, whatever the list shows. */
const THE_COMPLETED: Everything = { group: "completed", text: "" };

/** The numbers the engine was asked for a question. */
interface Counted {
  readonly count: number;
  readonly completed?: number;
}

export interface CommandsOfTheList {
  /** Every command with whether it is offered, and why not where it is not. */
  readonly offers: { readonly [A in Action]: Offer };
  /**
   * What a button, a row of the menu or a key asks for. A command that is not offered says
   * why and does nothing; one for named downloads is sent at once; one that removes, or is
   * for everything that is listed, asks first.
   */
  run(action: Action): void;
  /** What the user is being asked, if anything. */
  readonly asked: Asked | null;
  /** The answer yes. `deleteFiles` is the word about the files, from the box of that dialog. */
  confirm(deleteFiles: boolean): void;
  cancel(): void;
  /** What there is to show of the last command, if it did not do all it was asked. */
  readonly notice: Notice | null;
  dismiss(): void;
  /** Shows a text in the place of that, and says it: why something could not be selected. */
  tell(text: string): void;
}

/**
 * The commands of the list, for the toolbar, the menu of a row and the keys
 * (docs/phase-5b-plan.md, section 4.4). A command is for what is selected, and where nothing
 * is selected, for the download the keys are on.
 */
export function useCommands(downloads: DownloadsData, clipboard: Clipboard): CommandsOfTheList {
  const { list, counts, selection, commands, announcer } = downloads;
  const selected = useStore(selection.state);
  const busy = useStore(commands.state, (state) => state.busy !== null);
  const last = useStore(commands.state, (state) => state.last);
  const counted = useStore(counts.state, (state) => state.counts);
  const group = useStore(list.window, (state) => state.query.group);
  const text = useStore(list.window, (state) => state.query.text);
  const matching = useStore(list.window, (state) => state.matching);
  const [asked, setAsked] = useState<Asked | null>(null);
  /** What the page itself has to say: that an address could not be copied, or a count not made. */
  const [own, setOwn] = useState<Notice | null>(null);
  /** Counts every question, so that a count that arrives for an earlier one is dropped. */
  const question = useRef(0);

  const targets = useMemo(() => targetsOf(selected), [selected]);
  const offers = useMemo(
    () => offersOf({ targets, busy, counts: counted, listed: { group, text }, matching }),
    [targets, busy, counted, group, text, matching],
  );
  const notice = useMemo(() => {
    if (own !== null) {
      return own;
    }
    return last === null
      ? null
      : noticeOf(last, (id) => selection.state.getState().rows.get(id) ?? list.rows.get(id));
  }, [own, last, selection, list]);

  const said = (outcome: Outcome | null) => {
    if (outcome !== null) {
      announcer.say(saidOf(outcome));
    }
  };

  /** Asks the engine for the numbers a question shows, and puts them into it when they come. */
  const count = (numbers: () => Promise<Counted>, label: string) => {
    question.current += 1;
    const mine = question.current;
    numbers().then(
      (found) => {
        if (question.current === mine) {
          setAsked((before) => (before === null ? before : ({ ...before, ...found } as Asked)));
        }
      },
      (error: unknown) => {
        if (question.current === mine) {
          setAsked(null);
          setOwn({
            heading: strings.commands.failed(
              label,
              error instanceof Error ? error.message : String(error),
            ),
            lines: [],
          });
        }
      },
    );
  };

  const run = (action: Action) => {
    const offer = offers[action];
    if (!offer.offered) {
      if (offer.why !== null) {
        announcer.say(offer.why);
      }
      return;
    }
    setOwn(null);
    commands.dismiss();
    const label = strings.commands.labels[action];
    const of: Everything = { group, text };

    if (action === "clear_completed") {
      setAsked({ kind: "clear_completed", count: null });
      count(async () => ({ count: await commands.count("remove", THE_COMPLETED) }), label);
      return;
    }
    if (targets.kind === "none") {
      return;
    }
    if (action === "copy") {
      if (targets.kind === "some") {
        const addresses = targets.rows.map((row) => row.url);
        clipboard.write(addresses.join("\n")).then(
          () => {
            const written = strings.counted.addresses(
              addresses.length,
              formatCount(addresses.length),
            );
            announcer.say(strings.commands.copied(written));
          },
          (error: unknown) => {
            const reason = error instanceof Error ? error.message : String(error);
            setOwn({ heading: strings.commands.notCopied(reason), lines: [] });
          },
        );
      }
      return;
    }
    if (action === "remove") {
      if (targets.kind === "some") {
        setAsked({ kind: "remove", rows: targets.rows });
      } else {
        setAsked({ kind: "remove_everything", of, count: null, completed: null });
        count(async () => {
          const [all, completed] = await Promise.all([
            commands.count("remove", of),
            commands.countCompleted(of),
          ]);
          return { count: all, completed };
        }, label);
      }
      return;
    }
    if (!isStateCommand(action)) {
      return;
    }
    if (targets.kind === "some") {
      void commands
        .forThese(
          action,
          targets.rows.map((row) => row.id),
        )
        .then(said);
    } else {
      setAsked({ kind: "everything", command: action, of, count: null });
      count(async () => ({ count: await commands.count(action, of) }), label);
    }
  };

  const confirm = (deleteFiles: boolean) => {
    if (asked === null) {
      return;
    }
    question.current += 1;
    setAsked(null);
    /** A command for everything is over with what it was for: nothing stays selected as a whole. */
    const saidAndCleared = (outcome: Outcome | null) => {
      selection.clear();
      said(outcome);
    };
    switch (asked.kind) {
      case "everything":
        void commands.forEverything(asked.command, asked.of).then(saidAndCleared);
        break;
      case "remove":
        void commands
          .removeThese(
            asked.rows.map((row) => row.id),
            deleteFiles,
          )
          .then(said);
        break;
      case "remove_everything":
        void commands.removeEverything(asked.of, deleteFiles).then(saidAndCleared);
        break;
      case "clear_completed":
        // The files of the completed downloads stay, whatever was said: this dialog has no
        // box for them.
        void commands.removeEverything(THE_COMPLETED, false).then(said);
        break;
    }
  };

  const cancel = () => {
    question.current += 1;
    setAsked(null);
  };

  const dismiss = () => {
    setOwn(null);
    commands.dismiss();
  };

  const tell = (heading: string) => {
    setOwn({ heading, lines: [] });
  };

  return { offers, run, asked, confirm, cancel, notice, dismiss, tell };
}

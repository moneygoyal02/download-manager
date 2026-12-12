import { LIMITS, type DownloadState, type IdsResult, type RefusedId } from "@dlm/protocol";
import { createStore, type StoreApi } from "zustand/vanilla";

import type { EngineConnection } from "../bridge/engine";
import { statesFor, type Command, type StateCommand } from "./commands";
import type { ListQuery } from "./listStore";

/** How many refusals of one command are kept with their reasons. The others are counted. */
export const REFUSALS_KEPT = 20;

/** What became of a command. */
export interface Outcome {
  readonly command: Command;
  /** How many downloads the engine took the command for. */
  readonly accepted: number;
  /** How many it did nothing to. */
  readonly refused: number;
  /** The first of those, each with the reason the engine gave. */
  readonly reasons: readonly RefusedId[];
  /** Why the command was not carried out to its end, where it was not. */
  readonly failure: string | null;
}

/** The downloads of the list a command for everything is for: a group of them, and a text. */
export type Everything = Pick<ListQuery, "group" | "text">;

/** What the page knows of the command it is carrying out, and of the last one it carried out. */
export interface Commands {
  /** The command that is being carried out, if one is. One is carried out at a time. */
  readonly busy: Command | null;
  /** What became of the last command. */
  readonly last: Outcome | null;
}

/** Gathers what the engine answered to the requests of one command. */
class Tally {
  accepted = 0;
  refused = 0;
  readonly reasons: RefusedId[] = [];

  add(result: IdsResult): void {
    this.accepted += result.accepted.length;
    this.refused += result.refused.length;
    for (const refusal of result.refused) {
      if (this.reasons.length >= REFUSALS_KEPT) {
        break;
      }
      this.reasons.push(refusal);
    }
  }

  outcome(command: Command, failure: string | null): Outcome {
    return {
      command,
      accepted: this.accepted,
      refused: this.refused,
      reasons: this.reasons,
      failure,
    };
  }
}

/**
 * Tells the engine what to do with downloads (docs/phase-5b-plan.md, section 4.4): with
 * downloads that are named, in requests of at most a thousand numbers, or with everything a
 * group of the list holds, which is walked in portions without its rows being shown.
 *
 * The engine decides what a command does: a download that is not in a state for it is among
 * the refused, with the reason, and the others are done. What becomes of each download arrives
 * as an event, like every other change.
 *
 * **A file is deleted only on the word for it.** Whether the files of completed downloads go
 * with their records is said by whoever asks for a removal, each time; nothing here stands in
 * for that word.
 */
export class CommandRunner {
  readonly state: StoreApi<Commands>;
  private readonly connection: EngineConnection;

  constructor(connection: EngineConnection) {
    this.connection = connection;
    this.state = createStore<Commands>()(() => ({ busy: null, last: null }));
  }

  /** Changes the state of downloads that are named. */
  forThese(command: StateCommand, ids: readonly number[]): Promise<Outcome | null> {
    return this.carryOut(command, (tally) => this.these(command, ids, false, tally));
  }

  /**
   * Removes downloads that are named. `deleteFiles` says whether the files of the completed
   * ones are deleted with their records.
   */
  removeThese(ids: readonly number[], deleteFiles: boolean): Promise<Outcome | null> {
    return this.carryOut("remove", (tally) => this.these("remove", ids, deleteFiles, tally));
  }

  /** Changes the state of every download of a part of the list that the command is for. */
  forEverything(command: StateCommand, of: Everything): Promise<Outcome | null> {
    return this.carryOut(command, (tally) => this.everything(command, of, false, tally));
  }

  /**
   * Removes every download of a part of the list. `deleteFiles` says whether the files of the
   * completed ones are deleted with their records.
   */
  removeEverything(of: Everything, deleteFiles: boolean): Promise<Outcome | null> {
    return this.carryOut("remove", (tally) => this.everything("remove", of, deleteFiles, tally));
  }

  /**
   * How many downloads of a part of the list a command would be asked for: those in a state in
   * which the command does something. Asked before the command, so that it can be said first.
   */
  async count(command: Command, of: Everything): Promise<number> {
    return this.matching(statesFor(command, of.group), of.text);
  }

  /** How many downloads of a part of the list are complete: those whose files a removal can delete. */
  async countCompleted(of: Everything): Promise<number> {
    const states = statesFor("remove", of.group);
    const completed: DownloadState[] =
      states === null || states.includes("completed") ? ["completed"] : [];
    return this.matching(completed, of.text);
  }

  /** Forgets what became of the last command: whoever was shown it has seen it. */
  dismiss(): void {
    if (this.state.getState().last !== null) {
      this.state.setState({ last: null });
    }
  }

  /**
   * Carries out one command and says what became of it. While one is being carried out no
   * other is begun: the call is answered with nothing, and nothing was done.
   */
  private async carryOut(
    command: Command,
    work: (tally: Tally) => Promise<void>,
  ): Promise<Outcome | null> {
    if (this.state.getState().busy !== null) {
      return null;
    }
    this.state.setState({ busy: command });
    const tally = new Tally();
    let failure: string | null = null;
    try {
      await work(tally);
    } catch (error) {
      failure = error instanceof Error ? error.message : String(error);
    }
    const last = tally.outcome(command, failure);
    this.state.setState({ busy: null, last });
    return last;
  }

  private send(command: Command, ids: number[], deleteFiles: boolean): Promise<IdsResult> {
    return command === "remove"
      ? this.connection.call("downloads.remove", { ids, delete_file: deleteFiles })
      : this.connection.call(`downloads.${command}`, { ids });
  }

  private async these(
    command: Command,
    ids: readonly number[],
    deleteFiles: boolean,
    tally: Tally,
  ): Promise<void> {
    for (let from = 0; from < ids.length; from += LIMITS.many) {
      tally.add(await this.send(command, ids.slice(from, from + LIMITS.many), deleteFiles));
    }
  }

  private async matching(states: DownloadState[] | null, text: string): Promise<number> {
    if (states !== null && states.length === 0) {
      return 0;
    }
    const counted = await this.connection.call("downloads.list", {
      ...(states === null ? {} : { states }),
      ...(text === "" ? {} : { text }),
      length: 0,
    });
    return counted.matching;
  }

  /**
   * Walks a part of the list in portions and tells the engine the command for each portion.
   *
   * The part is asked for in the order in which its downloads were added, the oldest first, so
   * that a download that is added meanwhile stands behind everything. A command takes most
   * downloads out of the states it is asked for, which moves the others forward; so the same
   * place is read again after each portion, and a download that was told the command once is
   * not told it again. Where a portion holds nothing but such downloads, the walk moves on
   * behind them: they are the few that are at work and come to rest a moment later, and those
   * the engine refused.
   */
  private async everything(
    command: Command,
    of: Everything,
    deleteFiles: boolean,
    tally: Tally,
  ): Promise<void> {
    const states = statesFor(command, of.group);
    if (states !== null && states.length === 0) {
      return;
    }
    const told = new Set<number>();
    let offset = 0;
    for (;;) {
      const portion = await this.connection.call("downloads.list", {
        ...(states === null ? {} : { states }),
        ...(of.text === "" ? {} : { text: of.text }),
        sort: "added",
        order: "ascending",
        offset,
        length: LIMITS.listWindow,
      });
      if (portion.rows.length === 0) {
        return;
      }
      const ids = portion.rows.map((row) => row.id).filter((id) => !told.has(id));
      if (ids.length === 0) {
        offset += portion.rows.length;
        continue;
      }
      for (const id of ids) {
        told.add(id);
      }
      tally.add(await this.send(command, ids, deleteFiles));
    }
  }
}

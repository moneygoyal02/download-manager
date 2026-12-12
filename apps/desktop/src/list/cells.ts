import type { DownloadSummary } from "@dlm/protocol";

import { isAtWork } from "../state/groups";
import type { Numbers } from "../state/progressStore";

// What a download is called is said in one place, for the list and for everything else that
// names one.
export { endOfAddress, nameOf } from "../state/names";

/** How far a download is, as a row shows it. */
export interface Progress {
  /** Bytes of the file that are there. */
  readonly done: number;
  /** The size of the file, where a server has stated it. */
  readonly total: number | undefined;
  /** The part that is there, from 0 to 1. Not known without a size, unless the file is complete. */
  readonly fraction: number | undefined;
  /**
   * The same part in whole per cent, cut and not rounded: nothing is at a hundred before all
   * of it is there. Counted in whole numbers, so that 29 of 100 are 29 and never 28.
   */
  readonly percent: number | undefined;
}

/**
 * The numbers the engine sends for a download at work, if it is at work and they have
 * arrived. A row at rest shows its record: numbers of an earlier run of the download say
 * nothing of it any more.
 */
export function liveNumbers(
  row: DownloadSummary,
  numbers: Numbers | undefined,
): Numbers | undefined {
  return isAtWork(row.state) ? numbers : undefined;
}

/**
 * How far a download is. At work it is what has arrived, which is ahead of the record; at rest
 * it is the record. Nothing is computed between two messages of the engine.
 */
export function progressOf(row: DownloadSummary, numbers: Numbers | undefined): Progress {
  const total = row.total_size;
  if (row.state === "completed") {
    return { done: total ?? row.downloaded_size, total, fraction: 1, percent: 100 };
  }
  const done = liveNumbers(row, numbers)?.bytesDone ?? row.downloaded_size;
  if (total === undefined || total <= 0) {
    return { done, total, fraction: undefined, percent: undefined };
  }
  const there = Math.min(total, Math.max(0, done));
  return { done, total, fraction: there / total, percent: Math.floor((there * 100) / total) };
}

/** The rate of a download that is being fetched, as the engine last sent it. */
export function rateOf(row: DownloadSummary, numbers: Numbers | undefined): number | undefined {
  return row.state === "downloading" ? liveNumbers(row, numbers)?.bytesPerSecond : undefined;
}

/**
 * How many seconds a download still takes: what is missing, divided by the engine's own rate.
 * Not known without a size or without a rate (docs/phase-5b-plan.md, section 4.2).
 */
export function secondsLeft(
  row: DownloadSummary,
  numbers: Numbers | undefined,
): number | undefined {
  const rate = rateOf(row, numbers);
  const { done, total } = progressOf(row, numbers);
  if (rate === undefined || rate <= 0 || total === undefined || total <= 0) {
    return undefined;
  }
  return Math.max(0, total - done) / rate;
}

/** How many connections a download has at this moment, while it is at work. */
export function connectionsOf(
  row: DownloadSummary,
  numbers: Numbers | undefined,
): number | undefined {
  return liveNumbers(row, numbers)?.connections;
}

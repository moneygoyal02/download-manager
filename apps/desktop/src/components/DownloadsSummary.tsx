import { useStore } from "zustand";

import type { CountsStore } from "../state/countsStore";
import { formatRate } from "../state/format";
import { countOf } from "../state/groups";
import type { ProgressStore } from "../state/progressStore";
import { strings } from "../strings";

export interface DownloadsSummaryProps {
  counts: CountsStore;
  progress: ProgressStore;
}

/**
 * How many downloads are at work and how many wait, and the rate of those the engine's last
 * message named, added up. Every number is the engine's: the counts are one request, and
 * nothing is computed between two messages. It shows nothing until the engine has counted, and
 * where the last count failed it says so in place of numbers that may no longer hold.
 */
export function DownloadsSummary({ counts, progress }: DownloadsSummaryProps) {
  const held = useStore(counts.state, (state) => state.counts);
  const failure = useStore(counts.state, (state) => state.failure);
  const last = useStore(progress.totals, (state) => state.last);
  if (failure !== null) {
    return <span>{strings.status.notCounted(failure)}</span>;
  }
  if (held === null) {
    return null;
  }
  const atWork = countOf("at_work", held);
  return (
    <>
      <span>{strings.status.downloads(atWork, countOf("waiting", held))}</span>
      {atWork > 0 && last !== null && <span>{formatRate(last.bytesPerSecond)}</span>}
    </>
  );
}

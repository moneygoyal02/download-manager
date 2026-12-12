import type { ReactNode } from "react";
import { useStore } from "zustand";

import type { DownloadsData } from "../state/downloadsData";
import { formatCount } from "../state/format";
import type { ListQuery } from "../state/listStore";
import { strings } from "../strings";
import type { Column } from "./columns";
import { DownloadsTable, HEADER_HEIGHT, MOST_ROWS } from "./DownloadsTable";
import { useLate } from "./useLate";

/**
 * How long a list may be read before the page says that it is being read, in milliseconds. The
 * engine answers in a few of them: a note that came and went with every answer would be all
 * that is seen of it.
 */
export const READING_NOTE_AFTER_MS = 300;

export interface DownloadsViewProps {
  downloads: DownloadsData;
  /** The columns that are shown, in their order. */
  columns: readonly Column[];
  /** How high the table is, in pixels, where it is told and not measured: a test has no layout. */
  tableHeight?: number;
}

/**
 * The list of one group of the downloads, and what there is to say of it: that it is being
 * read, that it could not be read and why, how many downloads a search found, and that it
 * holds nothing. The table is there in each case, so that the heads of its columns keep their
 * place and their focus while the list under them is read anew.
 *
 * Nothing moves while another list is read: the table keeps its height, and the line that says
 * how many a search found keeps its place, without a number until there is one.
 */
export function DownloadsView({ downloads, columns, tableHeight }: DownloadsViewProps) {
  const { list, progress } = downloads;
  const query = useStore(list.window, (state) => state.query);
  const phase = useStore(list.window, (state) => state.phase);
  const failure = useStore(list.window, (state) => state.failure);
  const matching = useStore(list.window, (state) => state.matching);
  const label = strings.list.labels[query.group];
  const reading = matching === null && phase === "loading";
  const readingForLong = useLate(reading, READING_NOTE_AFTER_MS);

  const tryAgain = (
    <button
      type="button"
      className="ml-2 rounded border border-line px-2 py-0.5 text-content"
      onClick={() => {
        void downloads.tryAgain();
      }}
    >
      {strings.list.tryAgain}
    </button>
  );

  return (
    <section aria-label={label} className="flex min-h-0 flex-1 flex-col">
      {phase === "failed" && (
        <p role="alert" className="border-b border-line px-3 py-2 text-danger">
          {matching === null
            ? strings.list.notRead(failure ?? "")
            : strings.list.outOfDate(failure ?? "")}
          {tryAgain}
        </p>
      )}
      {query.text !== "" && (matching !== null || reading) && (
        <p className="border-b border-line px-3 py-1 text-xs text-content-muted">
          {/* A space that is not broken keeps the line as high as it is with a number. */}
          {matching === null ? "\u00a0" : strings.list.found(formatCount(matching))}
        </p>
      )}
      {matching !== null && matching > MOST_ROWS && (
        <p className="border-b border-line px-3 py-1 text-xs text-content-muted">
          {strings.list.tooLong(formatCount(MOST_ROWS))}
        </p>
      )}
      <div
        className={matching === 0 ? "relative flex-none" : "relative flex min-h-0 flex-1 flex-col"}
      >
        <DownloadsTable
          list={list}
          progress={progress}
          columns={columns}
          label={label}
          {...(tableHeight === undefined ? {} : { height: tableHeight })}
        />
        {readingForLong && (
          <p
            className="pointer-events-none absolute inset-x-0 p-4 text-content-muted"
            style={{ top: HEADER_HEIGHT }}
          >
            {strings.list.reading}
          </p>
        )}
      </div>
      {matching === 0 && <div className="max-w-xl p-4">{nothingToShow(query)}</div>}
    </section>
  );
}

/** What is said of a list that holds nothing: the narrowest reason first. */
function nothingToShow(query: ListQuery): ReactNode {
  if (query.text !== "") {
    return <p className="text-content-muted">{strings.list.noneFound(query.text)}</p>;
  }
  if (query.group !== "all") {
    return <p className="text-content-muted">{strings.list.emptyGroup}</p>;
  }
  return (
    <>
      <h2 className="text-lg font-semibold">{strings.list.emptyHeading}</h2>
      <p className="mt-2 text-content-muted">{strings.list.emptyBody}</p>
    </>
  );
}

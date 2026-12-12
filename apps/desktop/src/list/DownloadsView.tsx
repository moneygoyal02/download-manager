import { useState, type ReactNode } from "react";
import { useStore } from "zustand";

import type { Clipboard } from "../bridge/clipboard";
import { Announcements } from "../components/Announcements";
import { NoticeBar } from "../components/NoticeBar";
import type { DownloadsData } from "../state/downloadsData";
import { formatCount } from "../state/format";
import type { ListQuery } from "../state/listStore";
import { strings } from "../strings";
import type { Column } from "./columns";
import { CommandBar, MORE_BUTTON_ID } from "./CommandBar";
import { CommandDialog } from "./CommandDialog";
import { CommandMenu } from "./CommandMenu";
import { DownloadsTable, GRID_ID, HEADER_HEIGHT, MOST_ROWS, type Place } from "./DownloadsTable";
import { MORE_ACTIONS, ROW_ACTIONS } from "./offers";
import { useCommands } from "./useCommands";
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
  /** The clipboard an address is copied to when the user asks for it. */
  clipboard: Clipboard;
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
 *
 * Above the table stand the commands for what is selected, which the menu of a row offers too,
 * and what a command left undone. A command that removes, or is for everything that is listed,
 * asks first.
 */
export function DownloadsView({ downloads, columns, clipboard, tableHeight }: DownloadsViewProps) {
  const { list, progress, selection, announcer } = downloads;
  const query = useStore(list.window, (state) => state.query);
  const phase = useStore(list.window, (state) => state.phase);
  const failure = useStore(list.window, (state) => state.failure);
  const matching = useStore(list.window, (state) => state.matching);
  const label = strings.list.labels[query.group];
  const reading = matching === null && phase === "loading";
  const readingForLong = useLate(reading, READING_NOTE_AFTER_MS);
  const commands = useCommands(downloads, clipboard);
  const selected = useStore(selection.state, (state) => state.rows.size);
  const everything = useStore(selection.state, (state) => state.everything);
  /** The menu that is shown, if one is: that of a row, or that of the toolbar's last button. */
  const [menu, setMenu] = useState<{ of: "row" | "more"; at: Place } | null>(null);
  /** The menu goes, and the keys go back to where it was asked from: the list, or the button. */
  const closeMenu = () => {
    document.getElementById(menu?.of === "more" ? MORE_BUTTON_ID : GRID_ID)?.focus();
    setMenu(null);
  };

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
      <CommandBar
        offers={commands.offers}
        onRun={commands.run}
        onMore={(at) => {
          // Pressed again while its menu is shown, the button closes it. A click cannot reach
          // the button then, but a screen reader told to close what a button opened presses
          // that button, whatever lies over it.
          if (menu?.of === "more") {
            closeMenu();
          } else {
            setMenu({ of: "more", at });
          }
        }}
        moreIsOpen={menu?.of === "more"}
        selected={selected}
        everything={everything}
        matching={matching}
        onSelectAll={() => {
          selection.everything();
        }}
        onClear={() => {
          selection.clear();
        }}
      />
      <NoticeBar notice={commands.notice} onDismiss={commands.dismiss} />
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
          selection={selection}
          columns={columns}
          label={label}
          {...(tableHeight === undefined ? {} : { height: tableHeight })}
          onMenu={(at) => {
            setMenu({ of: "row", at });
          }}
          onRemove={() => {
            commands.run("remove");
          }}
          onSaid={commands.tell}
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
      <CommandMenu
        at={menu?.at ?? null}
        label={menu?.of === "more" ? strings.commands.moreMenu : strings.commands.menu}
        rows={menu?.of === "more" ? MORE_ACTIONS : ROW_ACTIONS}
        offers={commands.offers}
        onRun={commands.run}
        onClose={closeMenu}
      />
      <CommandDialog
        asked={commands.asked}
        onConfirm={commands.confirm}
        onCancel={commands.cancel}
      />
      <Announcements announcer={announcer} />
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

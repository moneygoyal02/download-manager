import type { DownloadSummary, ListColumn } from "@dlm/protocol";
import { memo, type CSSProperties, type ReactNode } from "react";
import { useStore } from "zustand";

import {
  formatBytes,
  formatCount,
  formatDuration,
  formatMoment,
  formatPercent,
  formatRate,
} from "../state/format";
import type { ListStore } from "../state/listStore";
import type { Numbers, ProgressStore } from "../state/progressStore";
import { isSelected, type SelectionStore } from "../state/selectionStore";
import { strings } from "../strings";
import { connectionsOf, nameOf, progressOf, rateOf, secondsLeft } from "./cells";
import type { Column } from "./columns";
import { useKeyed } from "./useKeyed";

/** How high a row is, in the pixels the page measures in. Every row has this height. */
export const ROW_HEIGHT = 28;

/** The name a row has in the document, by its place among all that match, counted from 0. */
export function rowElementId(position: number): string {
  return `downloads-row-${String(position)}`;
}

export interface DownloadRowProps {
  list: ListStore;
  progress: ProgressStore;
  selection: SelectionStore;
  /** The number of the download this row shows. */
  id: number;
  /** Its place among all that match, counted from 0. */
  position: number;
  columns: readonly Column[];
  /** Whether the keys are on this row. */
  active: boolean;
}

/**
 * One row of the list. It reads the row of its own download and the numbers of its own
 * download, and is drawn again when one of the two changes: a message of the engine that names
 * five downloads draws five rows (docs/architecture.md, section 8.3, rules 1 and 3). Whether
 * its download is selected it asks for itself, and is drawn again when that changes for it.
 *
 * Everything it shows is text. A name, a type or an address that a server wrote as markup is
 * shown as its characters.
 */
export const DownloadRow = memo(function DownloadRow({
  list,
  progress,
  selection,
  id,
  position,
  columns,
  active,
}: DownloadRowProps) {
  const row = useKeyed(list.rows, id);
  const numbers = useKeyed(progress.numbers, id);
  const selected = useStore(selection.state, (state) => isSelected(state, id));
  if (row === undefined) {
    // The window is being read again and this download is no longer in it.
    return <PendingRow position={position} columns={columns} active={active} selected={selected} />;
  }
  return (
    <div
      role="row"
      id={rowElementId(position)}
      data-position={position}
      data-active={active ? "true" : undefined}
      aria-rowindex={position + 2}
      aria-selected={selected}
      className="absolute left-0 flex min-w-full items-center border-b border-line"
      style={placeOf(position)}
    >
      {columns.map((column, index) => (
        <div
          key={column.id}
          role="gridcell"
          aria-colindex={index + 1}
          className={CELL_CLASSES[column.id]}
          style={{ width: column.width }}
          title={tipOf(column.id, row)}
        >
          {column.id === "progress" ? (
            <ProgressCell row={row} numbers={numbers} />
          ) : (
            textOf(column.id, row, numbers)
          )}
        </div>
      ))}
    </div>
  );
});

export interface PendingRowProps {
  position: number;
  columns: readonly Column[];
  active: boolean;
  /** Whether what stands here is selected: it is where everything is. */
  selected: boolean;
}

/**
 * The place of a row the page does not hold yet: the engine has been asked for the window it
 * is in. It has its place and its number among the rows, so that the keys and a screen reader
 * can be on it, and says that it is being read.
 */
export function PendingRow({ position, columns, active, selected }: PendingRowProps) {
  return (
    <div
      role="row"
      id={rowElementId(position)}
      data-position={position}
      data-active={active ? "true" : undefined}
      aria-rowindex={position + 2}
      aria-selected={selected}
      aria-busy="true"
      className="absolute left-0 flex min-w-full items-center border-b border-line text-content-muted"
      style={placeOf(position)}
    >
      <div role="gridcell" aria-colindex={1} aria-colspan={columns.length} className="px-2">
        {strings.list.rowOnItsWay}
      </div>
    </div>
  );
}

function placeOf(position: number): CSSProperties {
  return { top: position * ROW_HEIGHT, height: ROW_HEIGHT };
}

const TEXT = "shrink-0 truncate px-2";
const NUMBER = `${TEXT} text-right tabular-nums`;

const CELL_CLASSES: { readonly [C in ListColumn]: string } = {
  name: TEXT,
  size: NUMBER,
  progress: "flex shrink-0 items-center gap-2 px-2",
  speed: NUMBER,
  time_left: NUMBER,
  state: TEXT,
  added: `${TEXT} tabular-nums`,
  completed: `${TEXT} tabular-nums`,
  connections: NUMBER,
  address: TEXT,
};

/**
 * What a cell says when the pointer rests on it, for the two columns whose text is often longer
 * than the column is wide: the whole name, and the whole address. A download that has no name
 * yet is called by the end of its address, and says the whole address there.
 */
function tipOf(column: ListColumn, row: DownloadSummary): string | undefined {
  switch (column) {
    case "name":
      return row.file_name === undefined || row.file_name === "" ? row.url : row.file_name;
    case "address":
      return row.url;
    default:
      return undefined;
  }
}

/** What a cell says. A value that is not known is said by an empty cell, and by no made-up one. */
function textOf(column: ListColumn, row: DownloadSummary, numbers: Numbers | undefined): string {
  switch (column) {
    case "name":
      return nameOf(row);
    case "size":
      return row.total_size === undefined ? "" : formatBytes(row.total_size);
    case "progress": {
      const { done, percent } = progressOf(row, numbers);
      if (percent !== undefined) {
        return formatPercent(percent);
      }
      return done > 0 ? formatBytes(done) : "";
    }
    case "speed": {
      const rate = rateOf(row, numbers);
      return rate === undefined ? "" : formatRate(rate);
    }
    case "time_left": {
      const left = secondsLeft(row, numbers);
      return left === undefined ? "" : formatDuration(left);
    }
    case "state":
      return strings.list.states[row.state];
    case "added":
      return formatMoment(row.added_at);
    case "completed":
      return row.completed_at === undefined ? "" : formatMoment(row.completed_at);
    case "connections": {
      const connections = connectionsOf(row, numbers);
      return connections === undefined ? "" : formatCount(connections);
    }
    case "address":
      return row.url;
  }
}

/**
 * How far a download is: a bar and the per cent where the size of the file is known, and the
 * bytes that are there where it is not. The bar is for the eye and has no role: its number
 * stands beside it as text, and a number that changes four times a second is announced to
 * nobody (docs/architecture.md, section 8.4). It changes its width without a transition.
 */
function ProgressCell({
  row,
  numbers,
}: {
  row: DownloadSummary;
  numbers: Numbers | undefined;
}): ReactNode {
  const { fraction } = progressOf(row, numbers);
  const text = textOf("progress", row, numbers);
  if (fraction === undefined) {
    return <span className="min-w-0 flex-1 truncate text-right tabular-nums">{text}</span>;
  }
  return (
    <>
      <span aria-hidden="true" className="h-2 min-w-0 flex-1 overflow-hidden rounded-sm bg-line">
        <span
          className="block h-full bg-accent"
          style={{ width: `${String(Math.round(fraction * 1000) / 10)}%` }}
        />
      </span>
      <span className="w-11 shrink-0 text-right tabular-nums">{text}</span>
    </>
  );
}

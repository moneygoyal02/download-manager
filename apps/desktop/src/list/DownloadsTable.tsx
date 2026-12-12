import type { DownloadSummary, ListColumn, ListOrder, ListSort } from "@dlm/protocol";
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type MouseEvent,
  type RefObject,
} from "react";
import { useStore } from "zustand";

import { formatCount } from "../state/format";
import type { ListStore } from "../state/listStore";
import type { ProgressStore } from "../state/progressStore";
import { isSelected, MOST_SELECTED, type SelectionStore } from "../state/selectionStore";
import { strings } from "../strings";
import { SORT_OF, sortAfter, type Column } from "./columns";
import { DownloadRow, PendingRow, ROW_HEIGHT, rowElementId } from "./DownloadRow";

/** How high the row of the column heads is, in pixels. */
export const HEADER_HEIGHT = 30;

/** How many rows are drawn beyond those on screen, on each side, so that a short scroll shows no gap. */
export const ROWS_BESIDE = 6;

/**
 * The most rows the list lays out. A document cannot be made taller than a browser allows an
 * element to be, which is some thirty-three million pixels: a million rows are below that.
 */
export const MOST_ROWS = 1_000_000;

/** The name the table has in the document. */
export const GRID_ID = "downloads-grid";

/** How far from the left edge of a row its commands are shown when the keys ask for them. */
const MENU_INSET = 24;

/** The place of the row an event happened in, or `null` where it happened in no row. */
function positionOf(target: EventTarget): number | null {
  const row = (target as Element).closest("[data-position]");
  const position = Number(row?.getAttribute("data-position") ?? Number.NaN);
  return Number.isInteger(position) ? position : null;
}

/** The name the head of a column has in the document. */
export function headElementId(column: ListColumn): string {
  return `downloads-head-${column}`;
}

/** A place of the window, in the pixels the page measures in. */
export interface Place {
  readonly x: number;
  readonly y: number;
}

export interface DownloadsTableProps {
  list: ListStore;
  progress: ProgressStore;
  /** What is selected, and which download the keys are on. */
  selection: SelectionStore;
  /** The columns that are shown, in their order. */
  columns: readonly Column[];
  /** What the table is called: the group it shows. */
  label: string;
  /** How high the table is, in pixels, where it is told and not measured: a test has no layout. */
  height?: number;
  /** The commands for what is selected are asked for, at a place of the window. */
  onMenu?(at: Place): void;
  /** What is selected is to be removed: the Delete key. */
  onRemove?(): void;
  /** Something is to be said to the user: why a row was not selected. */
  onSaid?(text: string): void;
}

/** The row the keys are on: its place among all that match, and the download that stands there. */
interface Active {
  readonly position: number;
  readonly id: number | undefined;
}

/**
 * The list of the downloads as a table: the second half of "windowed twice"
 * (docs/architecture.md, section 8.3, rule 2). The engine hands out the rows of the part that
 * is looked at, and this puts into the document the rows that are on screen and a few beside
 * them, whatever the list holds. Rows have one height, so which rows are on screen is arithmetic
 * on how far the table is scrolled.
 *
 * It is a grid with the count of all rows and the place of each, so that a screen reader says
 * "row 4,312 of 100,000" of a row that has just been read. The table itself has the focus, and
 * names the row the keys are on: the arrows, the page keys, Home and End move through all rows,
 * also those that are not in the document yet.
 *
 * **Selecting.** A click selects a row and no other; with the control key it selects one more
 * or takes one out; with the shift key it selects from where the last one was chosen to here.
 * Space does to the row the keys are on what a click with the control key does, the keys that
 * move select on their way while the shift key is held, and Ctrl+A selects everything the list
 * holds, also what the page has never read. Downloads are selected by their numbers. A row that
 * is not read yet can have the keys and cannot be selected: of a range, the rows the page holds
 * are selected.
 */
export function DownloadsTable({
  list,
  progress,
  selection,
  columns,
  label,
  height,
  onMenu,
  onRemove,
  onSaid,
}: DownloadsTableProps) {
  const query = useStore(list.window, (state) => state.query);
  const matching = useStore(list.window, (state) => state.matching);
  const offset = useStore(list.window, (state) => state.offset);
  const order = useStore(list.window, (state) => state.order);
  const grid = useRef<HTMLDivElement>(null);
  // A list that is known to hold nothing is as high as its heads, and what is said of it stands
  // below them. A list that is being read keeps the place it had: its rows come back into it.
  const empty = matching === 0;
  const bodyHeight = Math.max(0, useHeight(grid, height, empty) - HEADER_HEIGHT);
  const rowsOnScreen = Math.ceil(bodyHeight / ROW_HEIGHT);
  const rows = Math.min(matching ?? 0, MOST_ROWS);
  const [first, setFirst] = useState(0);
  const [active, setActive] = useState<Active | null>(null);
  /** The place a range of rows is selected from: where a row was last chosen by itself. */
  const [anchor, setAnchor] = useState<number | null>(null);
  const everything = useStore(selection.state, (state) => state.everything);

  // Another list begins at its first row, with the keys on none. The table stays in the
  // document through it: the head of a column that was pressed keeps the focus.
  const [listed, setListed] = useState(query);
  if (listed !== query) {
    setListed(query);
    setFirst(0);
    setActive(null);
    setAnchor(null);
  }
  useLayoutEffect(() => {
    if (grid.current !== null) {
      grid.current.scrollTop = 0;
    }
  }, [query]);

  const idAt = (position: number): number | undefined =>
    position >= offset && position < offset + order.length ? order[position - offset] : undefined;

  /** The row at a place, if the page holds it. */
  const rowAt = (position: number): DownloadSummary | undefined => {
    const id = idAt(position);
    return id === undefined ? undefined : list.rows.get(id);
  };

  // The selection is told which download the keys are on: a command is for it where nothing
  // is selected, and a change of its state is said.
  const activeId = active?.id;
  useEffect(() => {
    selection.setCursor(activeId === undefined ? null : (list.rows.get(activeId) ?? null));
  }, [selection, list, activeId]);
  useEffect(
    () => () => {
      // A table that is gone has the keys on nothing.
      selection.setCursor(null);
    },
    [selection],
  );

  // The store is told what is looked at, and asks for another window when that comes near the
  // edge of what it holds.
  useEffect(() => {
    list.lookAt(first, rowsOnScreen);
  }, [list, first, rowsOnScreen]);

  // The row the keys are on follows its download when the window was read again and the
  // download stands elsewhere in it. A download that is gone from where it stood leaves the
  // keys at that place, on what stands there now.
  useEffect(() => {
    setActive((before) => {
      if (before === null) {
        return before;
      }
      if (rows === 0) {
        return null;
      }
      const index = before.id === undefined ? -1 : order.indexOf(before.id);
      if (index >= 0) {
        const position = offset + index;
        return position === before.position ? before : { position, id: before.id };
      }
      const position = Math.min(before.position, rows - 1);
      const held = position >= offset && position < offset + order.length;
      const id = held ? order[position - offset] : before.id;
      return position === before.position && id === before.id ? before : { position, id };
    });
  }, [order, offset, rows]);

  const scrolled = () => {
    const element = grid.current;
    if (element !== null) {
      setFirst(Math.max(0, Math.floor(element.scrollTop / ROW_HEIGHT)));
    }
  };

  /** Puts the keys on a row, and scrolls no further than it takes to have that row on screen. */
  const moveTo = (wanted: number) => {
    const position = Math.min(Math.max(0, wanted), rows - 1);
    setActive({ position, id: idAt(position) });
    const element = grid.current;
    if (element === null) {
      return;
    }
    const top = position * ROW_HEIGHT;
    if (top < element.scrollTop) {
      element.scrollTop = top;
    } else if (top + ROW_HEIGHT > element.scrollTop + bodyHeight) {
      element.scrollTop = top + ROW_HEIGHT - bodyHeight;
    }
    scrolled();
  };

  /**
   * Selects the rows from where a row was last chosen by itself to a place, as far as the page
   * holds them, in the place of what was selected.
   */
  const selectTo = (position: number, from: number) => {
    const [low, high] = from <= position ? [from, position] : [position, from];
    const held: DownloadSummary[] = [];
    for (let at = low; at <= high; at += 1) {
      const row = rowAt(at);
      if (row !== undefined) {
        held.push(row);
      }
    }
    selection.these(held);
  };

  /** Selects a row that is not selected, and takes one that is out of the selection. */
  const toggle = (row: DownloadSummary) => {
    if (selection.state.getState().everything) {
      onSaid?.(strings.selection.everythingIsWhole);
    } else if (!selection.toggle(row)) {
      onSaid?.(strings.selection.tooMany(formatCount(MOST_SELECTED)));
    }
  };

  /** Asks for the commands at the row the keys are on. */
  const menuAtTheKeys = () => {
    const row = active === null ? null : document.getElementById(rowElementId(active.position));
    const box = (row ?? grid.current)?.getBoundingClientRect();
    if (box !== undefined) {
      onMenu?.({ x: box.left + MENU_INSET, y: box.bottom });
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    // The keys of the heads of the columns, which stand inside the table, are their own.
    if (event.target !== event.currentTarget || event.altKey) {
      return;
    }
    const withControl = event.ctrlKey || event.metaKey;
    if (withControl && event.key.toLowerCase() === "a") {
      event.preventDefault();
      if (rows > 0) {
        selection.everything();
      }
      return;
    }
    if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
      event.preventDefault();
      menuAtTheKeys();
      return;
    }
    if (withControl && event.key !== "Home" && event.key !== "End") {
      // With the control key only these are the table's: the others are nobody's yet.
      return;
    }
    if (event.key === "Escape") {
      selection.clear();
      return;
    }
    if (event.key === "Delete") {
      event.preventDefault();
      onRemove?.();
      return;
    }
    if (rows === 0) {
      return;
    }
    if (event.key === " ") {
      event.preventDefault();
      const position = active?.position ?? first;
      if (active === null) {
        setActive({ position, id: idAt(position) });
      }
      const row = rowAt(position);
      if (row !== undefined) {
        setAnchor(position);
        toggle(row);
      }
      return;
    }
    const page = Math.max(1, rowsOnScreen - 1);
    const from = active?.position;
    let wanted: number;
    switch (event.key) {
      case "ArrowDown":
        wanted = from === undefined ? first : from + 1;
        break;
      case "ArrowUp":
        wanted = from === undefined ? first : from - 1;
        break;
      case "PageDown":
        wanted = (from ?? first) + page;
        break;
      case "PageUp":
        wanted = (from ?? first) - page;
        break;
      case "Home":
        wanted = 0;
        break;
      case "End":
        wanted = rows - 1;
        break;
      default:
        return;
    }
    event.preventDefault();
    const position = Math.min(Math.max(0, wanted), rows - 1);
    moveTo(position);
    if (event.shiftKey) {
      // The keys select on their way, from where a row was last chosen by itself.
      const begun = anchor ?? from ?? position;
      setAnchor(begun);
      selectTo(position, begun);
    } else {
      setAnchor(position);
    }
  };

  const onClick = (event: MouseEvent<HTMLDivElement>) => {
    const position = positionOf(event.target);
    if (position === null) {
      return;
    }
    setActive({ position, id: idAt(position) });
    const row = rowAt(position);
    if (row === undefined) {
      // A row that is not read yet has the keys, and is not selected: nobody knows what it is.
      return;
    }
    if (event.shiftKey) {
      selectTo(position, anchor ?? position);
      if (anchor === null) {
        setAnchor(position);
      }
    } else if (event.ctrlKey || event.metaKey) {
      setAnchor(position);
      toggle(row);
    } else {
      setAnchor(position);
      selection.only(row);
    }
  };

  const onContextMenu = (event: MouseEvent<HTMLDivElement>) => {
    const position = positionOf(event.target);
    if (position === null) {
      // The heads of the columns have no commands.
      return;
    }
    event.preventDefault();
    setActive({ position, id: idAt(position) });
    const row = rowAt(position);
    // The commands are for what is selected. A row outside the selection is selected by itself
    // first, so that they are for what was pointed at.
    if (row !== undefined && !isSelected(selection.state.getState(), row.id)) {
      setAnchor(position);
      selection.only(row);
    }
    onMenu?.({ x: event.clientX, y: event.clientY });
  };

  const onFocus = () => {
    // The keys are on a row from the moment the table has them: the first that is on screen.
    if (active === null && rows > 0) {
      setActive({ position: first, id: idAt(first) });
    }
  };

  const from = Math.max(0, first - ROWS_BESIDE);
  const to = Math.min(rows, first + rowsOnScreen + ROWS_BESIDE);
  const positions: number[] = [];
  for (let position = from; position < to; position += 1) {
    positions.push(position);
  }
  const width = columns.reduce((sum, column) => sum + column.width, 0);
  const activeIsDrawn = active !== null && active.position >= from && active.position < to;

  return (
    <div
      ref={grid}
      id={GRID_ID}
      role="grid"
      aria-label={label}
      aria-rowcount={rows + 1}
      aria-colcount={columns.length}
      aria-multiselectable="true"
      aria-activedescendant={activeIsDrawn ? rowElementId(active.position) : undefined}
      tabIndex={0}
      className={
        empty ? "relative flex-none overflow-auto" : "relative min-h-0 flex-1 overflow-auto"
      }
      style={height === undefined || empty ? undefined : { height }}
      onScroll={scrolled}
      onKeyDown={onKeyDown}
      onClick={onClick}
      onContextMenu={onContextMenu}
      onFocus={onFocus}
    >
      <div
        role="rowgroup"
        className="sticky top-0 z-10 min-w-full border-b border-line bg-surface-muted"
        style={{ height: HEADER_HEIGHT, width }}
      >
        <div role="row" aria-rowindex={1} className="flex h-full items-center">
          {columns.map((column, index) => (
            <ColumnHead
              key={column.id}
              column={column}
              index={index}
              sort={query.sort}
              order={query.order}
              onSort={(pressed) => {
                list.setQuery(sortAfter(query, pressed));
              }}
            />
          ))}
        </div>
      </div>
      <div
        role="rowgroup"
        className="relative min-w-full"
        style={{ height: rows * ROW_HEIGHT, width }}
      >
        {positions.map((position) => {
          const id = idAt(position);
          const isActive = active?.position === position;
          return id === undefined ? (
            <PendingRow
              key={`at-${String(position)}`}
              position={position}
              columns={columns}
              active={isActive}
              selected={everything}
            />
          ) : (
            <DownloadRow
              key={id}
              list={list}
              progress={progress}
              selection={selection}
              id={id}
              position={position}
              columns={columns}
              active={isActive}
            />
          );
        })}
      </div>
    </div>
  );
}

interface ColumnHeadProps {
  column: Column;
  index: number;
  /** What the list is sorted by, and in which direction. */
  sort: ListSort;
  order: ListOrder;
  onSort(pressed: ListSort): void;
}

/**
 * The head of a column. Where the engine can sort by the column it is a button: pressed once it
 * sorts the list by the column, and pressed again it turns the list round. The engine sorts;
 * the page orders nothing.
 */
function ColumnHead({ column, index, sort, order, onSort }: ColumnHeadProps) {
  const key = SORT_OF[column.id];
  const title = strings.list.columns[column.id];
  const sorted = key !== undefined && key === sort;
  return (
    <div
      id={headElementId(column.id)}
      role="columnheader"
      aria-colindex={index + 1}
      aria-sort={key === undefined ? undefined : sorted ? order : "none"}
      className="shrink-0 truncate px-2 font-semibold"
      style={{ width: column.width }}
    >
      {key === undefined ? (
        title
      ) : (
        <button
          type="button"
          className="max-w-full truncate text-left"
          onClick={() => {
            onSort(key);
          }}
        >
          {title}
          {sorted && <span aria-hidden="true">{order === "ascending" ? " ▲" : " ▼"}</span>}
        </button>
      )}
    </div>
  );
}

/**
 * How high an element is on screen: measured, and measured again when it changes, unless the
 * height is given. Nothing runs between two changes. `laidOutAnew` is what the element's own
 * layout depends on: when it changes, the element is measured before it is drawn, so that no
 * picture is made with the height it had before.
 */
function useHeight(
  element: RefObject<HTMLElement | null>,
  given: number | undefined,
  laidOutAnew: boolean,
): number {
  const [measured, setMeasured] = useState(0);
  useLayoutEffect(() => {
    const target = element.current;
    if (given !== undefined || target === null) {
      return undefined;
    }
    const measure = () => {
      setMeasured(target.clientHeight);
    };
    measure();
    if (typeof ResizeObserver !== "function") {
      return undefined;
    }
    const observer = new ResizeObserver(measure);
    observer.observe(target);
    return () => {
      observer.disconnect();
    };
  }, [element, given, laidOutAnew]);
  return given ?? measured;
}

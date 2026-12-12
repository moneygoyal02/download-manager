import type { ListColumn, ListOrder, ListSort } from "@dlm/protocol";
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

import type { ListStore } from "../state/listStore";
import type { ProgressStore } from "../state/progressStore";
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

/** The name the head of a column has in the document. */
export function headElementId(column: ListColumn): string {
  return `downloads-head-${column}`;
}

export interface DownloadsTableProps {
  list: ListStore;
  progress: ProgressStore;
  /** The columns that are shown, in their order. */
  columns: readonly Column[];
  /** What the table is called: the group it shows. */
  label: string;
  /** How high the table is, in pixels, where it is told and not measured: a test has no layout. */
  height?: number;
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
 */
export function DownloadsTable({ list, progress, columns, label, height }: DownloadsTableProps) {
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

  // Another list begins at its first row, with the keys on none. The table stays in the
  // document through it: the head of a column that was pressed keeps the focus.
  const [listed, setListed] = useState(query);
  if (listed !== query) {
    setListed(query);
    setFirst(0);
    setActive(null);
  }
  useLayoutEffect(() => {
    if (grid.current !== null) {
      grid.current.scrollTop = 0;
    }
  }, [query]);

  const idAt = (position: number): number | undefined =>
    position >= offset && position < offset + order.length ? order[position - offset] : undefined;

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

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    // The keys of the heads of the columns, which stand inside the table, are their own.
    if (event.target !== event.currentTarget || rows === 0 || event.altKey || event.metaKey) {
      return;
    }
    // With the control key only Home and End are the table's: the others are nobody's yet.
    if (event.ctrlKey && event.key !== "Home" && event.key !== "End") {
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
    moveTo(wanted);
  };

  const onClick = (event: MouseEvent<HTMLDivElement>) => {
    const row = (event.target as Element).closest("[data-position]");
    const position = Number(row?.getAttribute("data-position") ?? Number.NaN);
    if (Number.isInteger(position)) {
      setActive({ position, id: idAt(position) });
    }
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
      aria-activedescendant={activeIsDrawn ? rowElementId(active.position) : undefined}
      tabIndex={0}
      className={
        empty ? "relative flex-none overflow-auto" : "relative min-h-0 flex-1 overflow-auto"
      }
      style={height === undefined || empty ? undefined : { height }}
      onScroll={scrolled}
      onKeyDown={onKeyDown}
      onClick={onClick}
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
            />
          ) : (
            <DownloadRow
              key={id}
              list={list}
              progress={progress}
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

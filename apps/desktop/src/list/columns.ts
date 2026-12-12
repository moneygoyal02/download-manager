import {
  LIMITS,
  type ColumnSetting,
  type ListColumn,
  type ListOrder,
  type ListSort,
} from "@dlm/protocol";

import { DEFAULT_QUERY } from "../state/listStore";

/** One column of the table, as it is drawn. */
export interface Column {
  readonly id: ListColumn;
  /** How wide it is, in the pixels the page measures in. */
  readonly width: number;
}

/**
 * Every column the list has, in the order in which the page places them by itself, each as
 * wide as it is by itself, and whether it is shown while nothing is remembered
 * (docs/phase-5b-plan.md, sections 4.1 and 4.2). The six that are shown are as wide together
 * as the list is in a window of the size the program opens with, so that such a window shows
 * all of them without being scrolled sideways.
 */
export const COLUMNS: readonly ColumnSetting[] = [
  { id: "name", width: 244, shown: true },
  { id: "size", width: 80, shown: true },
  { id: "progress", width: 140, shown: true },
  { id: "speed", width: 90, shown: true },
  { id: "time_left", width: 86, shown: true },
  { id: "state", width: 110, shown: true },
  { id: "added", width: 140, shown: false },
  { id: "completed", width: 140, shown: false },
  { id: "connections", width: 100, shown: false },
  { id: "address", width: 360, shown: false },
];

const KNOWN: ReadonlySet<string> = new Set(COLUMNS.map((column) => column.id));

/**
 * The columns that are shown, in their order. What the interface remembers comes first, as it
 * is remembered; a column that is not named there is placed where the page places it by itself.
 * A column that a later version named and this one does not know is passed over, and a width
 * outside what a setting may hold is brought inside it. A list is never left without a column:
 * with every one hidden, the name is shown.
 */
export function shownColumns(remembered: readonly ColumnSetting[] | undefined): Column[] {
  const named = new Map<ListColumn, ColumnSetting>();
  for (const column of remembered ?? []) {
    if (KNOWN.has(column.id) && !named.has(column.id)) {
      named.set(column.id, column);
    }
  }
  const placed = [...named.values(), ...COLUMNS.filter((column) => !named.has(column.id))];
  const shown = placed
    .filter((column) => column.shown)
    .map(({ id, width }) => ({ id, width: within(width) }));
  if (shown.length > 0) {
    return shown;
  }
  return COLUMNS.filter((column) => column.id === "name").map(({ id, width }) => ({ id, width }));
}

function within(width: number): number {
  if (!Number.isFinite(width)) {
    return LIMITS.columnWidthLeast;
  }
  return Math.min(LIMITS.columnWidthMost, Math.max(LIMITS.columnWidthLeast, Math.round(width)));
}

/**
 * What the list is sorted by when the head of a column is pressed. The engine sorts, and has
 * five keys; a column without one cannot be sorted by.
 */
export const SORT_OF: { readonly [C in ListColumn]?: ListSort } = {
  name: "name",
  size: "size",
  state: "state",
  added: "added",
  completed: "completed",
};

/** The direction a list has when it is first sorted by a key: what is looked for stands first. */
export const FIRST_ORDER: { readonly [S in ListSort]: ListOrder } = {
  name: "ascending",
  state: "ascending",
  size: "descending",
  added: "descending",
  completed: "descending",
};

/**
 * The sort of the list after the head of a column was pressed. The first time the list is
 * sorted by the key of that column, in its first direction; the second time it is turned
 * round; and the third time it has its own order again, the newest first, which a list must be
 * able to come back to also while the column of that key is not shown.
 */
export function sortAfter(
  now: { readonly sort: ListSort; readonly order: ListOrder },
  pressed: ListSort,
): { sort: ListSort; order: ListOrder } {
  const first = FIRST_ORDER[pressed];
  if (now.sort !== pressed) {
    return { sort: pressed, order: first };
  }
  if (now.order === first) {
    return { sort: pressed, order: first === "ascending" ? "descending" : "ascending" };
  }
  // The order the list has by itself is the page's to say, in one place.
  return pressed === DEFAULT_QUERY.sort
    ? { sort: pressed, order: first }
    : { sort: DEFAULT_QUERY.sort, order: DEFAULT_QUERY.order };
}

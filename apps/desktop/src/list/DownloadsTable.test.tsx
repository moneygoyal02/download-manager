import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { formatMoment } from "../state/format";
import { FakeEngine } from "../test/fakeEngine";
import { startedPageData, untilRead } from "../test/pageData";
import { COLUMNS, shownColumns } from "./columns";
import { ROW_HEIGHT } from "./DownloadRow";
import { DownloadsTable, HEADER_HEIGHT, MOST_ROWS, ROWS_BESIDE } from "./DownloadsTable";

/** Ten rows are on screen: the table is as high as its heads and ten rows. */
const ON_SCREEN = 10;
const HEIGHT = HEADER_HEIGHT + ON_SCREEN * ROW_HEIGHT;

async function renderTable(engine: FakeEngine, columns = shownColumns(undefined)) {
  const data = await startedPageData(engine);
  const asked = { menu: vi.fn(), remove: vi.fn(), said: vi.fn() };
  const { unmount } = render(
    <DownloadsTable
      list={data.downloads.list}
      progress={data.downloads.progress}
      selection={data.downloads.selection}
      columns={columns}
      label="All downloads"
      height={HEIGHT}
      onMenu={asked.menu}
      onRemove={asked.remove}
      onSaid={asked.said}
    />,
  );
  const grid = screen.getByRole("grid", { name: "All downloads" });
  /** The numbers of the downloads that are selected one by one. */
  const selected = () => [...data.downloads.selection.state.getState().rows.keys()];
  return { ...data, grid, asked, selected, unmount };
}

/** The rows of the downloads that are in the document, without the row of the heads. */
function rows(): HTMLElement[] {
  return screen.getAllByRole("row").slice(1);
}

function rowAt(position: number): HTMLElement {
  const row = document.getElementById(`downloads-row-${String(position)}`);
  if (row === null) {
    throw new Error(`no row at ${String(position)} is in the document`);
  }
  return row;
}

function scrollTo(grid: HTMLElement, position: number): void {
  fireEvent.scroll(grid, { target: { scrollTop: position * ROW_HEIGHT } });
}

/** What the cells of a row say, in the order of the columns. */
function cells(row: HTMLElement): string[] {
  return within(row)
    .getAllByRole("gridcell")
    .map((cell) => cell.textContent);
}

describe("the table of the downloads", () => {
  it("puts into the document the rows that are on screen and a few beside them, whatever the list holds", async () => {
    const engine = new FakeEngine();
    engine.seed(2000, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid } = await renderTable(engine);

    expect(rows()).toHaveLength(ON_SCREEN + ROWS_BESIDE);
    // The count of all rows and the place of each are said, also of rows that are not there.
    expect(grid).toHaveAttribute("aria-rowcount", "2001");
    expect(grid).toHaveAttribute("aria-colcount", "6");
    expect(rowAt(0)).toHaveAttribute("aria-rowindex", "2");
    // The newest first: the download that was added last stands first.
    expect(within(rowAt(0)).getByText("file-2000.bin")).toBeInTheDocument();
    expect(within(rowAt(15)).getByText("file-1985.bin")).toBeInTheDocument();
  });

  it("draws the rows that are on screen after it was scrolled, and no more of them than before", async () => {
    const engine = new FakeEngine();
    engine.seed(2000, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid } = await renderTable(engine);

    scrollTo(grid, 300);

    expect(rows()).toHaveLength(ON_SCREEN + 2 * ROWS_BESIDE);
    expect(rowAt(300)).toHaveAttribute("aria-rowindex", "302");
    expect(within(rowAt(300)).getByText("file-1700.bin")).toBeInTheDocument();
    expect(document.getElementById("downloads-row-0")).toBeNull();
    expect(document.getElementById(`downloads-row-${String(300 - ROWS_BESIDE)}`)).not.toBeNull();
    expect(
      document.getElementById(`downloads-row-${String(300 + ON_SCREEN + ROWS_BESIDE)}`),
    ).toBeNull();
  });

  it("asks the engine for another window when what is on screen comes near the edge of what is held", async () => {
    const engine = new FakeEngine();
    engine.seed(2000, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid, downloads } = await renderTable(engine);
    expect(engine.count("downloads.list")).toBe(1);

    // A hundred rows and more are held behind what is on screen: nothing is asked for.
    scrollTo(grid, 300);
    await untilRead(downloads);
    expect(engine.count("downloads.list")).toBe(1);

    scrollTo(grid, 450);
    await untilRead(downloads);
    expect(engine.count("downloads.list")).toBe(2);
    expect(downloads.list.window.getState().offset).toBe(205);
    expect(within(rowAt(450)).getByText("file-1550.bin")).toBeInTheDocument();
    // Never more rows than a window of the engine has, wherever the list is looked at.
    expect(downloads.list.rows.size).toBe(500);
  });

  it("gives a row its place before the row is read, and shows it when it is", async () => {
    const engine = new FakeEngine();
    engine.seed(5000, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid, downloads } = await renderTable(engine);
    const held = engine.hold("downloads.list");

    scrollTo(grid, 3000);

    // The engine has been asked and has not answered: the rows have their places, and say so.
    const waiting = rowAt(3000);
    expect(waiting).toHaveAttribute("aria-rowindex", "3002");
    expect(waiting).toHaveAttribute("aria-busy", "true");
    expect(waiting).toHaveTextContent("Reading this row.");
    expect(rows()).toHaveLength(ON_SCREEN + 2 * ROWS_BESIDE);

    act(() => {
      held.end();
    });
    await untilRead(downloads);
    expect(within(rowAt(3000)).getByText("file-2000.bin")).toBeInTheDocument();
    expect(rowAt(3000)).not.toHaveAttribute("aria-busy");
  });

  it("shows what the engine has on record of a download, each value in its column", async () => {
    const engine = new FakeEngine();
    const added = new Date(2026, 11, 12, 9, 30).getTime();
    const completed = new Date(2026, 11, 12, 9, 45).getTime();
    engine.seed(1, () => ({
      file_name: "ubuntu-mini.iso",
      state: "completed",
      total_size: 102_760_448,
      downloaded_size: 102_760_448,
      added_at: added,
      completed_at: completed,
    }));
    await renderTable(engine, shownColumns(COLUMNS.map((column) => ({ ...column, shown: true }))));

    expect(screen.getAllByRole("columnheader").map((head) => head.textContent)).toEqual([
      "Name",
      "Size",
      "Progress",
      "Speed",
      "Time left",
      "State",
      "Added ▼",
      "Completed",
      "Connections",
      "Address",
    ]);
    // Each head has a name in the document, by its column and whatever it says.
    expect(screen.getAllByRole("columnheader").map((head) => head.id)).toEqual(
      COLUMNS.map((column) => `downloads-head-${column.id}`),
    );
    expect(cells(rowAt(0))).toEqual([
      "ubuntu-mini.iso",
      "98.0 MiB",
      "100 %",
      "",
      "",
      "Completed",
      formatMoment(added),
      formatMoment(completed),
      "",
      engine.row(1)?.url,
    ]);
  });

  it("leaves a cell empty where a value is not known, and invents none", async () => {
    const engine = new FakeEngine();
    engine.seed(1, () => ({ state: "queued" }));
    await renderTable(engine);

    // No size, nothing of the file there, no rate, no time left.
    expect(cells(rowAt(0))).toEqual(["file-1.bin", "", "", "", "", "Waiting"]);
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
  });

  it("calls a download that has no name yet by the end of its address, and says the whole address as a tip", async () => {
    const engine = new FakeEngine();
    engine.seed(2, (index) => (index === 0 ? {} : { file_name: "named by its server.iso" }));
    await renderTable(engine);

    const unnamed = within(rowAt(1)).getAllByRole("gridcell")[0];
    expect(unnamed).toHaveTextContent("file-1.bin");
    expect(unnamed).toHaveAttribute("title", engine.row(1)?.url);
    const named = within(rowAt(0)).getAllByRole("gridcell")[0];
    expect(named).toHaveTextContent("named by its server.iso");
    expect(named).toHaveAttribute("title", "named by its server.iso");
  });

  it("shows the numbers the engine sends for a download at work, in that row", async () => {
    const engine = new FakeEngine();
    engine.seed(3, (index) => ({
      file_name: `file-${String(index + 1)}.bin`,
      state: "downloading",
      total_size: 104_857_600,
      downloaded_size: 10_485_760,
    }));
    await renderTable(engine);
    // Before a message has arrived a row shows its record.
    expect(cells(rowAt(1)).slice(2, 5)).toEqual(["10 %", "", ""]);

    act(() => {
      engine.progress([[2, 65_011_712, 4_299_161, 4]]);
    });

    // 62 MiB of 100, at 4.1 MiB a second: 38 MiB are missing, which take ten seconds.
    expect(cells(rowAt(1)).slice(0, 6)).toEqual([
      "file-2.bin",
      "100 MiB",
      "62 %",
      "4.1 MiB/s",
      "0:10",
      "Fetching",
    ]);
    // The rows of the others say what they said.
    expect(cells(rowAt(0)).slice(2, 5)).toEqual(["10 %", "", ""]);
    expect(cells(rowAt(2)).slice(2, 5)).toEqual(["10 %", "", ""]);
  });

  it("draws the row of a download that changed, and leaves the others as they are", async () => {
    const engine = new FakeEngine();
    engine.seed(3, (index) => ({ file_name: `file-${String(index + 1)}.bin`, state: "queued" }));
    const { downloads } = await renderTable(engine);
    const before = rows();
    // Each row in the document listens for its own download, and for no other.
    expect(downloads.list.rows.listenedKeys()).toBe(3);

    act(() => {
      engine.change(2, { state: "paused" });
    });

    const after = rows();
    expect(cells(rowAt(1))[5]).toBe("Paused");
    expect(cells(rowAt(0))[5]).toBe("Waiting");
    expect(cells(rowAt(2))[5]).toBe("Waiting");
    // The same rows stand in the document: none was made anew.
    expect(after.map((row, index) => row === before[index])).toEqual([true, true, true]);
    await untilRead(downloads);
  });

  it("shows a name that is written as markup as its characters", async () => {
    const engine = new FakeEngine();
    const name = '<img src="x" onerror="alert(1)"><b>report</b>.pdf';
    engine.seed(1, () => ({ file_name: name }));
    await renderTable(engine);

    expect(screen.getByText(name)).toBeInTheDocument();
    expect(document.querySelector("img")).toBeNull();
    expect(document.querySelector("b")).toBeNull();
  });

  it("is a grid that names the row the keys are on, and moves through all rows with the keys", async () => {
    const engine = new FakeEngine();
    engine.seed(2000, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid, downloads } = await renderTable(engine);
    const user = userEvent.setup();

    // The table is one stop of the Tab key. With the focus on it, the keys are on a row.
    await user.tab();
    expect(grid).toHaveFocus();
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-0");
    expect(rowAt(0)).toHaveAttribute("data-active", "true");

    await user.keyboard("{ArrowDown}{ArrowDown}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-2");
    await user.keyboard("{ArrowUp}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-1");
    expect(rowAt(0)).not.toHaveAttribute("data-active");

    // A page further: nine rows, and the table scrolls no further than it takes to show the row.
    await user.keyboard("{PageDown}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-10");
    expect(grid.scrollTop).toBe(ROW_HEIGHT);
    await user.keyboard("{PageUp}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-1");

    // To the end of a list of which the page holds the beginning: the row has its place and
    // the keys at once, and is read then.
    await user.keyboard("{End}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-1999");
    expect(grid.scrollTop).toBe(2000 * ROW_HEIGHT - ON_SCREEN * ROW_HEIGHT);
    await untilRead(downloads);
    expect(within(rowAt(1999)).getByText("file-1.bin")).toBeInTheDocument();
    expect(rowAt(1999)).toHaveAttribute("aria-rowindex", "2001");
    // Past the end there is nothing.
    await user.keyboard("{ArrowDown}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-1999");

    await user.keyboard("{Home}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-0");
    expect(grid.scrollTop).toBe(0);
    await user.keyboard("{ArrowUp}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-0");
    await untilRead(downloads);
  });

  it("puts the keys on a row that is clicked", async () => {
    const engine = new FakeEngine();
    engine.seed(20, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid } = await renderTable(engine);

    await userEvent.click(within(rowAt(4)).getByText("file-16.bin"));

    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-4");
    await userEvent.keyboard("{ArrowDown}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-5");
  });

  it("names no row while the row the keys are on is not in the document, and comes back to it with a key", async () => {
    const engine = new FakeEngine();
    engine.seed(2000, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid, downloads } = await renderTable(engine);
    await userEvent.tab();
    await userEvent.keyboard("{ArrowDown}");

    scrollTo(grid, 900);
    await untilRead(downloads);
    expect(grid).not.toHaveAttribute("aria-activedescendant");

    await userEvent.keyboard("{ArrowDown}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-2");
    expect(grid.scrollTop).toBe(2 * ROW_HEIGHT);
    await untilRead(downloads);
  });

  it("keeps the keys on their download when the list is read again and the download stands elsewhere", async () => {
    const engine = new FakeEngine();
    engine.seed(5, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid, downloads } = await renderTable(engine);
    await userEvent.tab();
    await userEvent.keyboard("{ArrowDown}");
    expect(within(rowAt(1)).getByText("file-4.bin")).toBeInTheDocument();
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-1");

    // A download is added: with the newest first, every other stands one place further down.
    act(() => {
      engine.add({ file_name: "file-6.bin" });
    });
    await waitFor(() => {
      expect(downloads.list.window.getState().matching).toBe(6);
    });

    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-2");
    expect(within(rowAt(2)).getByText("file-4.bin")).toBeInTheDocument();
    expect(rowAt(2)).toHaveAttribute("data-active", "true");
  });

  it("leaves the keys at their place when the download that stood there is gone", async () => {
    const engine = new FakeEngine();
    engine.seed(5, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid, downloads } = await renderTable(engine);
    await userEvent.tab();
    await userEvent.keyboard("{End}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-4");

    act(() => {
      engine.remove(1);
    });
    await waitFor(() => {
      expect(downloads.list.window.getState().matching).toBe(4);
    });

    // The list ends one row sooner: the keys are on its last row.
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-3");
    expect(within(rowAt(3)).getByText("file-2.bin")).toBeInTheDocument();
  });

  it("has the engine sort the list when the head of a column is pressed, turns it round when pressed again, and gives it its own order back the third time", async () => {
    const engine = new FakeEngine();
    engine.seed(3, (index) => ({ file_name: ["b.bin", "c.bin", "a.bin"][index] ?? "" }));
    const { downloads } = await renderTable(engine);
    const head = (name: string) => screen.getByRole("columnheader", { name });
    const names = () => rows().map((row) => cells(row)[0]);
    // The list has its own order, the newest first: no column that is shown says it is sorted by.
    expect(head("Name")).toHaveAttribute("aria-sort", "none");
    expect(head("Size")).toHaveAttribute("aria-sort", "none");
    expect(names()).toEqual(["a.bin", "c.bin", "b.bin"]);
    // A column the engine has no key for cannot be sorted by, and has no button.
    expect(head("Progress")).not.toHaveAttribute("aria-sort");
    expect(within(head("Progress")).queryByRole("button")).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Name" }));
    await untilRead(downloads);

    expect(engine.requests.at(-1)?.params).toMatchObject({ sort: "name", order: "ascending" });
    expect(head("Name")).toHaveAttribute("aria-sort", "ascending");
    expect(names()).toEqual(["a.bin", "b.bin", "c.bin"]);
    // The head that was pressed is still there, with the focus: the table was not made anew.
    expect(screen.getByRole("button", { name: "Name" })).toHaveFocus();

    await userEvent.click(screen.getByRole("button", { name: "Name" }));
    await untilRead(downloads);

    expect(engine.requests.at(-1)?.params).toMatchObject({ sort: "name", order: "descending" });
    expect(head("Name")).toHaveAttribute("aria-sort", "descending");
    expect(names()).toEqual(["c.bin", "b.bin", "a.bin"]);

    await userEvent.click(screen.getByRole("button", { name: "Name" }));
    await untilRead(downloads);

    expect(engine.requests.at(-1)?.params).toMatchObject({ sort: "added", order: "descending" });
    expect(head("Name")).toHaveAttribute("aria-sort", "none");
    expect(names()).toEqual(["a.bin", "c.bin", "b.bin"]);
  });

  it("shows by which column it is sorted, also when that is the column of its own order", async () => {
    const engine = new FakeEngine();
    engine.seed(2);
    const all = shownColumns(COLUMNS.map((column) => ({ ...column, shown: true })));
    const { downloads } = await renderTable(engine, all);
    const added = () => screen.getByRole("columnheader", { name: "Added" });
    expect(added()).toHaveAttribute("aria-sort", "descending");

    await userEvent.click(screen.getByRole("button", { name: "Added" }));
    await untilRead(downloads);
    expect(added()).toHaveAttribute("aria-sort", "ascending");
    expect(engine.requests.at(-1)?.params).toMatchObject({ sort: "added", order: "ascending" });

    await userEvent.click(screen.getByRole("button", { name: "Added" }));
    await untilRead(downloads);
    expect(added()).toHaveAttribute("aria-sort", "descending");
  });

  it("begins another list at its first row, with the keys on no row", async () => {
    const engine = new FakeEngine();
    engine.seed(2000, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid, downloads } = await renderTable(engine);
    await userEvent.tab();
    await userEvent.keyboard("{PageDown}{PageDown}{PageDown}");
    expect(grid.scrollTop).toBeGreaterThan(0);

    act(() => {
      downloads.list.setQuery({ sort: "name", order: "ascending" });
    });
    await untilRead(downloads);

    expect(grid.scrollTop).toBe(0);
    expect(grid).not.toHaveAttribute("aria-activedescendant");
    expect(within(rowAt(0)).getByText("file-1.bin")).toBeInTheDocument();
  });

  it("leaves the keys of the heads of its columns to them", async () => {
    const engine = new FakeEngine();
    engine.seed(20);
    const { grid, downloads } = await renderTable(engine);
    await userEvent.tab();
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-0");

    // The next stop of the Tab key is the head of the first column that can be sorted by.
    await userEvent.tab();
    expect(screen.getByRole("button", { name: "Name" })).toHaveFocus();
    await userEvent.keyboard("{ArrowDown}{End}");

    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-0");
    await untilRead(downloads);
  });

  it("lays out a million rows at the most", async () => {
    const engine = new FakeEngine();
    engine.seed(3);
    const { grid, downloads } = await renderTable(engine);

    // A list longer than a document can be made tall: as if the engine had counted so many.
    act(() => {
      downloads.list.window.setState({ matching: 2 * MOST_ROWS });
    });

    expect(grid).toHaveAttribute("aria-rowcount", String(MOST_ROWS + 1));
    const body = screen.getAllByRole("rowgroup")[1];
    expect(body).toHaveStyle({ height: `${String(MOST_ROWS * ROW_HEIGHT)}px` });
  });
});

describe("selecting in the table", () => {
  /** Twenty downloads, the newest first: the row at place 0 is download 20. */
  async function twenty() {
    const engine = new FakeEngine();
    engine.seed(20, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    return renderTable(engine);
  }

  /** The places of the rows in the document that say they are selected. */
  function selectedPlaces(): number[] {
    return rows()
      .filter((row) => row.getAttribute("aria-selected") === "true")
      .map((row) => Number(row.getAttribute("data-position")));
  }

  it("selects the row that is clicked and no other, by the number of its download", async () => {
    const { grid, selected } = await twenty();
    expect(grid).toHaveAttribute("aria-multiselectable", "true");
    // Every row says whether it is selected.
    expect(rows().every((row) => row.getAttribute("aria-selected") === "false")).toBe(true);

    await userEvent.click(rowAt(2));
    expect(selected()).toEqual([18]);
    expect(selectedPlaces()).toEqual([2]);

    await userEvent.click(rowAt(5));
    expect(selected()).toEqual([15]);
    expect(selectedPlaces()).toEqual([5]);
  });

  it("selects one more with the control key, and takes one out that was selected", async () => {
    const { selected } = await twenty();
    const user = userEvent.setup();

    await user.click(rowAt(2));
    await user.keyboard("{Control>}");
    await user.click(rowAt(4));
    await user.click(rowAt(7));
    expect(selected()).toEqual([18, 16, 13]);
    expect(selectedPlaces()).toEqual([2, 4, 7]);

    await user.click(rowAt(4));
    await user.keyboard("{/Control}");
    expect(selected()).toEqual([18, 13]);
  });

  it("selects with the shift key from where a row was last chosen by itself to the row that is clicked", async () => {
    const { selected } = await twenty();
    const user = userEvent.setup();

    await user.click(rowAt(3));
    await user.keyboard("{Shift>}");
    await user.click(rowAt(6));
    expect(selected()).toEqual([17, 16, 15, 14]);

    // The range begins where it began, in the other direction too.
    await user.click(rowAt(1));
    await user.keyboard("{/Shift}");
    expect(selected()).toEqual([19, 18, 17]);
  });

  it("selects the row the keys are on with Space and takes it out again; the keys that move select nothing", async () => {
    const { grid, selected } = await twenty();
    await userEvent.tab();
    await userEvent.keyboard("{ArrowDown}{ArrowDown}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-2");
    expect(selected()).toEqual([]);

    await userEvent.keyboard(" ");
    expect(selected()).toEqual([18]);
    await userEvent.keyboard("{ArrowDown} ");
    expect(selected()).toEqual([18, 17]);
    await userEvent.keyboard(" ");
    expect(selected()).toEqual([18]);
  });

  it("selects on the way of the keys that move while the shift key is held", async () => {
    const { grid, selected } = await twenty();
    await userEvent.tab();
    await userEvent.keyboard("{ArrowDown}");

    await userEvent.keyboard("{Shift>}{ArrowDown}{ArrowDown}{/Shift}");
    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-3");
    expect(selected()).toEqual([19, 18, 17]);

    // Back by one: the range ends where the keys are.
    await userEvent.keyboard("{Shift>}{ArrowUp}{/Shift}");
    expect(selected()).toEqual([19, 18]);
    await userEvent.keyboard("{Shift>}{End}{/Shift}");
    expect(selected()).toHaveLength(19);
  });

  it("selects everything the list holds with Ctrl+A, also what the page has never read, and nothing with Escape", async () => {
    const engine = new FakeEngine();
    engine.seed(5000, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid, downloads, selected } = await renderTable(engine);
    const held = engine.hold("downloads.list");
    await userEvent.tab();

    await userEvent.keyboard("{Control>}a{/Control}");

    expect(downloads.selection.state.getState().everything).toBe(true);
    expect(selected()).toEqual([]);
    expect(rows().every((row) => row.getAttribute("aria-selected") === "true")).toBe(true);
    // A row that is not read yet is selected with everything else.
    scrollTo(grid, 3000);
    expect(rowAt(3000)).toHaveAttribute("aria-busy", "true");
    expect(rowAt(3000)).toHaveAttribute("aria-selected", "true");

    await userEvent.keyboard("{Escape}");
    expect(downloads.selection.state.getState().everything).toBe(false);
    expect(rowAt(3000)).toHaveAttribute("aria-selected", "false");
    held.end();
    await untilRead(downloads);
  });

  it("gives a row that is not read yet the keys, and does not select it", async () => {
    const engine = new FakeEngine();
    engine.seed(5000, (index) => ({ file_name: `file-${String(index + 1)}.bin` }));
    const { grid, downloads, selected } = await renderTable(engine);
    const held = engine.hold("downloads.list");
    scrollTo(grid, 3000);

    await userEvent.click(rowAt(3002));

    expect(grid).toHaveAttribute("aria-activedescendant", "downloads-row-3002");
    expect(selected()).toEqual([]);
    expect(downloads.selection.state.getState().cursor).toBeNull();
    act(() => {
      held.end();
    });
    await untilRead(downloads);
    // Read, it is the download the keys are on.
    await waitFor(() => {
      expect(downloads.selection.state.getState().cursor?.file_name).toBe("file-1998.bin");
    });
  });

  it("says which download the keys are on, and that they are on none when the table is gone", async () => {
    const { downloads, unmount } = await twenty();
    expect(downloads.selection.state.getState().cursor).toBeNull();

    await userEvent.tab();
    await userEvent.keyboard("{ArrowDown}");
    expect(downloads.selection.state.getState().cursor?.id).toBe(19);

    unmount();
    expect(downloads.selection.state.getState().cursor).toBeNull();
  });

  it("keeps a download selected when the list is sorted anew, wherever it stands then", async () => {
    const engine = new FakeEngine();
    engine.seed(3, (index) => ({ file_name: ["b.bin", "c.bin", "a.bin"][index] ?? "" }));
    const { downloads, selected } = await renderTable(engine);

    // The newest first: a.bin stands at the top.
    await userEvent.click(rowAt(0));
    expect(selected()).toEqual([3]);

    await userEvent.click(screen.getByRole("button", { name: "Name" }));
    await userEvent.click(screen.getByRole("button", { name: "Name" }));
    await untilRead(downloads);

    // By name, from the end: c.bin, b.bin, a.bin.
    expect(selected()).toEqual([3]);
    expect(selectedPlaces()).toEqual([2]);
  });

  it("asks for the removal of what is selected with Delete, and for the commands with the menu key", async () => {
    const { asked } = await twenty();
    await userEvent.tab();
    await userEvent.keyboard("{ArrowDown}");

    await userEvent.keyboard("{Delete}");
    expect(asked.remove).toHaveBeenCalledTimes(1);

    await userEvent.keyboard("{ContextMenu}");
    await userEvent.keyboard("{Shift>}{F10}{/Shift}");
    expect(asked.menu).toHaveBeenCalledTimes(2);
    // At the row the keys are on: a place of the window, which a document without a layout
    // has at its corner.
    expect(asked.menu).toHaveBeenLastCalledWith({ x: 24, y: 0 });
  });

  it("selects a row outside the selection by itself when its commands are asked for, and leaves a selection it is in", async () => {
    const { asked, selected } = await twenty();
    const user = userEvent.setup();
    await user.click(rowAt(2));
    await user.keyboard("{Control>}");
    await user.click(rowAt(4));
    await user.keyboard("{/Control}");

    fireEvent.contextMenu(rowAt(4), { clientX: 300, clientY: 200 });
    expect(selected()).toEqual([18, 16]);
    expect(asked.menu).toHaveBeenLastCalledWith({ x: 300, y: 200 });

    fireEvent.contextMenu(rowAt(9), { clientX: 310, clientY: 260 });
    expect(selected()).toEqual([11]);
    expect(asked.menu).toHaveBeenCalledTimes(2);

    // The heads of the columns have no commands.
    fireEvent.contextMenu(screen.getByRole("columnheader", { name: "Size" }));
    expect(asked.menu).toHaveBeenCalledTimes(2);
  });

  it("says why a row is not selected one by one while everything is selected", async () => {
    const { asked, downloads } = await twenty();
    const user = userEvent.setup();
    await user.tab();
    await user.keyboard("{Control>}a");

    await user.click(rowAt(3));
    await user.keyboard("{/Control}");

    expect(downloads.selection.state.getState().everything).toBe(true);
    expect(asked.said).toHaveBeenCalledWith(expect.stringMatching(/selected as a whole/));
  });
});

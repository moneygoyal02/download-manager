import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { FakeEngine } from "../test/fakeEngine";
import { pageData, startedPageData, untilRead, type PageData } from "../test/pageData";
import { shownColumns } from "./columns";
import { ROW_HEIGHT } from "./DownloadRow";
import { DownloadsView, READING_NOTE_AFTER_MS } from "./DownloadsView";
import { HEADER_HEIGHT, MOST_ROWS } from "./DownloadsTable";

/** How high the table of these tests is: its heads and ten rows. */
const TABLE_HEIGHT = HEADER_HEIGHT + 10 * ROW_HEIGHT;

function renderView(data: PageData) {
  render(
    <DownloadsView
      downloads={data.downloads}
      columns={shownColumns(undefined)}
      tableHeight={TABLE_HEIGHT}
    />,
  );
}

/** The rows of the downloads that are in the document, without the row of the heads. */
function rows(): HTMLElement[] {
  return screen.getAllByRole("row").slice(1);
}

describe("the view of the list", () => {
  it("says that the downloads are being read when the engine takes long to answer, and shows no row until it has", async () => {
    const engine = new FakeEngine();
    engine.seed(3);
    const data = pageData(engine);
    const held = engine.hold("downloads.list");
    renderView(data);
    void data.downloads.start();

    // An answer that comes in a moment is not announced: the note would only flicker.
    expect(screen.queryByText("Reading the downloads.")).not.toBeInTheDocument();
    expect(rows()).toHaveLength(0);
    await waitFor(() => {
      expect(held.waiting()).toBe(1);
    });
    expect(screen.queryByRole("heading", { name: "No downloads yet" })).not.toBeInTheDocument();
    // It is said once the engine has taken longer than that.
    expect(
      await screen.findByText("Reading the downloads.", undefined, {
        timeout: READING_NOTE_AFTER_MS + 2000,
      }),
    ).toBeInTheDocument();
    expect(rows()).toHaveLength(0);

    act(() => {
      held.end();
    });
    await untilRead(data.downloads);
    expect(screen.queryByText("Reading the downloads.")).not.toBeInTheDocument();
    expect(rows()).toHaveLength(3);
  });

  it("keeps the table and the line of the search where they are while another list is read", async () => {
    const engine = new FakeEngine();
    engine.seed(40, (index) => ({ file_name: `holiday-${String(index)}.jpg` }));
    const data = await startedPageData(engine);
    renderView(data);
    const grid = screen.getByRole("grid");
    expect(grid).toHaveStyle({ height: `${String(TABLE_HEIGHT)}px` });
    act(() => {
      data.downloads.list.setQuery({ text: "holiday" });
    });
    const line = await screen.findByText("40 found");
    await untilRead(data.downloads);

    // The engine takes its time over the next list.
    const held = engine.hold("downloads.list");
    act(() => {
      data.downloads.list.setQuery({ text: "holiday-1" });
    });
    await waitFor(() => {
      expect(held.waiting()).toBe(1);
    });

    // Nothing is held of the new list, and nothing has moved: the table is the same one, as
    // high as it was, and the line is the same one, with no number of another list in it.
    expect(rows()).toHaveLength(0);
    expect(screen.getByRole("grid")).toBe(grid);
    expect(grid).toHaveStyle({ height: `${String(TABLE_HEIGHT)}px` });
    expect(line).toBeInTheDocument();
    expect(line).not.toHaveTextContent(/found/);
    expect(screen.queryByText("Reading the downloads.")).not.toBeInTheDocument();

    act(() => {
      held.end();
    });
    await untilRead(data.downloads);
    expect(line).toHaveTextContent("11 found");
    expect(grid).toHaveStyle({ height: `${String(TABLE_HEIGHT)}px` });
  });

  it("is as high as its heads when it is known to hold nothing, and takes its place again when another list is read", async () => {
    const engine = new FakeEngine();
    engine.seed(3);
    const data = await startedPageData(engine);
    renderView(data);
    const grid = screen.getByRole("grid");

    act(() => {
      data.downloads.list.setQuery({ group: "failed" });
    });
    expect(await screen.findByText("No download is in this group.")).toBeInTheDocument();
    expect(grid.style.height).toBe("");

    const held = engine.hold("downloads.list");
    act(() => {
      data.downloads.list.setQuery({ group: "all" });
    });
    // Before the engine has answered: the list is not known to be empty any more.
    expect(grid).toHaveStyle({ height: `${String(TABLE_HEIGHT)}px` });
    expect(screen.queryByText("No download is in this group.")).not.toBeInTheDocument();
    act(() => {
      held.end();
    });
    await untilRead(data.downloads);
    expect(rows()).toHaveLength(3);
  });

  it("is called by the group it shows", async () => {
    const data = await startedPageData();
    renderView(data);
    expect(screen.getByRole("region", { name: "All downloads" })).toBeInTheDocument();
    expect(screen.getByRole("grid", { name: "All downloads" })).toBeInTheDocument();

    act(() => {
      data.downloads.list.setQuery({ group: "waits_for_you" });
    });

    expect(screen.getByRole("region", { name: "Downloads that wait for you" })).toBeInTheDocument();
    expect(screen.getByRole("grid", { name: "Downloads that wait for you" })).toBeInTheDocument();
    await untilRead(data.downloads);
  });

  it("says that nothing is on record, that no download is in a group, or that a search found none", async () => {
    const engine = new FakeEngine();
    const data = await startedPageData(engine);
    renderView(data);
    expect(screen.getByRole("heading", { name: "No downloads yet" })).toBeInTheDocument();
    expect(screen.getByText(/it cannot add one yet/)).toBeInTheDocument();

    act(() => {
      engine.add({ file_name: "ubuntu-mini.iso", state: "paused" });
    });
    await waitFor(() => {
      expect(rows()).toHaveLength(1);
    });
    expect(screen.queryByRole("heading", { name: "No downloads yet" })).not.toBeInTheDocument();

    act(() => {
      data.downloads.list.setQuery({ group: "failed" });
    });
    expect(await screen.findByText("No download is in this group.")).toBeInTheDocument();
    expect(rows()).toHaveLength(0);

    act(() => {
      data.downloads.list.setQuery({ group: "all", text: "<b>debian</b>" });
    });
    // What was looked for is said as it was typed, as text.
    expect(
      await screen.findByText("No download here has “<b>debian</b>” in its name or its address."),
    ).toBeInTheDocument();
    expect(document.querySelector("b")).toBeNull();
    expect(screen.getByText("0 found")).toBeInTheDocument();
  });

  it("says how many downloads a search found", async () => {
    const engine = new FakeEngine();
    engine.seed(1500, (index) => ({
      file_name: index < 1200 ? `holiday-${String(index)}.jpg` : `report-${String(index)}.pdf`,
    }));
    const data = await startedPageData(engine);
    renderView(data);
    expect(screen.queryByText(/found$/)).not.toBeInTheDocument();

    act(() => {
      data.downloads.list.setQuery({ text: "holiday" });
    });

    expect(await screen.findByText("1,200 found")).toBeInTheDocument();
    await untilRead(data.downloads);
  });

  it("says why the downloads could not be read, and reads them when asked to try again", async () => {
    const engine = new FakeEngine();
    engine.seed(2);
    engine.unreachable = true;
    const data = pageData(engine);
    renderView(data);
    await data.downloads.start();

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The downloads could not be read. the shell did not answer",
    );
    expect(rows()).toHaveLength(0);

    engine.unreachable = false;
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));

    await untilRead(data.downloads);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(rows()).toHaveLength(2);
    expect(engine.following()).toEqual(["downloads", "progress"]);
  });

  it("keeps the rows it has when a later reading fails, and says that they may be out of date", async () => {
    const engine = new FakeEngine();
    engine.seed(2);
    const data = await startedPageData(engine);
    renderView(data);
    expect(rows()).toHaveLength(2);

    engine.failNext("downloads.list", "internal", "internal error (reference 000011)");
    act(() => {
      data.downloads.list.readAgain();
    });

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "This list could not be read again and may be out of date. internal error (reference 000011)",
    );
    expect(rows()).toHaveLength(2);

    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    await untilRead(data.downloads);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("says so when a list is longer than it can lay out", async () => {
    const engine = new FakeEngine();
    engine.seed(3);
    const data = await startedPageData(engine);
    renderView(data);
    expect(screen.queryByText(/too long to be laid out/)).not.toBeInTheDocument();

    act(() => {
      data.downloads.list.window.setState({ matching: MOST_ROWS + 1 });
    });

    expect(screen.getByText(/its first 1,000,000 rows can be scrolled to/)).toBeInTheDocument();
  });
});

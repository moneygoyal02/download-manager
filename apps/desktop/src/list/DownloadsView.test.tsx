import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import type { DownloadState } from "@dlm/protocol";

import { FakeEngine } from "../test/fakeEngine";
import {
  FakeClipboard,
  pageData,
  startedPageData,
  untilRead,
  type PageData,
} from "../test/pageData";
import { shownColumns } from "./columns";
import { ROW_HEIGHT } from "./DownloadRow";
import { DownloadsView, READING_NOTE_AFTER_MS } from "./DownloadsView";
import { HEADER_HEIGHT, MOST_ROWS } from "./DownloadsTable";

/** How high the table of these tests is: its heads and ten rows. */
const TABLE_HEIGHT = HEADER_HEIGHT + 10 * ROW_HEIGHT;

function renderView(data: PageData, clipboard = new FakeClipboard()) {
  render(
    <DownloadsView
      downloads={data.downloads}
      columns={shownColumns(undefined)}
      clipboard={clipboard}
      tableHeight={TABLE_HEIGHT}
    />,
  );
  return clipboard;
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

describe("the commands of the list", () => {
  /** A list of downloads in these states, the oldest first, with its view; the newest stands at the top. */
  async function listed(states: readonly DownloadState[]) {
    const engine = new FakeEngine();
    engine.seed(states.length, (index) => ({
      file_name: `file-${String(index + 1)}.bin`,
      state: states[index] ?? "queued",
    }));
    const data = await startedPageData(engine);
    const clipboard = renderView(data);
    return { ...data, clipboard };
  }

  function rowOf(name: string): HTMLElement {
    const row = screen.getByText(name).closest<HTMLElement>("[role=row]");
    if (row === null) {
      throw new Error(`no row says ${name}`);
    }
    return row;
  }

  function command(name: string): HTMLElement {
    return within(screen.getByRole("toolbar")).getByRole("button", { name });
  }

  /** A command that has no button of its own: the last button of the toolbar shows it. */
  async function further(name: string): Promise<HTMLElement> {
    await userEvent.click(command("More"));
    return within(screen.getByRole("menu", { name: "More commands" })).getByRole("menuitem", {
      name,
    });
  }

  /** The parameters of the requests of one method, as the engine received them. */
  function requestsOf(engine: FakeEngine, method: string): Record<string, unknown>[] {
    return engine.requests
      .filter((request) => request.method === method)
      .map((request) => request.params as Record<string, unknown>);
  }

  /** What the page has said to whoever listens, the newest last. */
  function said(): (string | null)[] {
    return [...screen.getByRole("log").children].map((saying) => saying.textContent);
  }

  it("tells the engine a command for the row that was clicked, and says what became of it", async () => {
    const { engine, downloads } = await listed(["downloading", "downloading", "queued"]);

    await userEvent.click(rowOf("file-2.bin"));
    await userEvent.click(command("Pause"));

    await waitFor(() => {
      expect(said()).toContain("Pause: done for 1 download.");
    });
    expect(requestsOf(engine, "downloads.pause")).toEqual([{ ids: [2] }]);
    expect(within(rowOf("file-2.bin")).getByText("Paused")).toBeInTheDocument();
    // And the state the download has come to, a moment later.
    expect(await screen.findByText("file-2.bin: Paused")).toBeInTheDocument();
    // The command did all it was asked: there is nothing to show beside the list itself.
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    await untilRead(downloads);
  });

  it("is for the download the keys are on where nothing is selected", async () => {
    const { engine, downloads } = await listed(["paused", "paused", "paused"]);
    act(() => {
      screen.getByRole("grid").focus();
    });
    await userEvent.keyboard("{ArrowDown}");
    expect(downloads.selection.state.getState().rows.size).toBe(0);

    await userEvent.click(command("Stop"));

    await waitFor(() => {
      expect(requestsOf(engine, "downloads.stop")).toEqual([{ ids: [2] }]);
    });
    await untilRead(downloads);
  });

  it("offers what the state of the selection allows, and says why it does not offer the rest", async () => {
    const { engine } = await listed(["completed", "paused"]);
    // Nothing is selected, and the keys are on no row.
    expect(command("Pause")).toHaveAccessibleDescription(
      "No download is selected, and the keys are on none.",
    );

    await userEvent.click(rowOf("file-1.bin"));

    expect(command("Remove")).not.toHaveAttribute("aria-disabled");
    expect(command("Pause")).toHaveAttribute("aria-disabled", "true");
    expect(command("Pause")).toHaveAccessibleDescription(
      "Pause does nothing for a download that is complete.",
    );
    // Asked all the same, it sends nothing and says why.
    await userEvent.click(command("Pause"));
    expect(engine.count("downloads.pause")).toBe(0);
    expect(said()).toEqual(["Pause does nothing for a download that is complete."]);
  });

  it("shows what the engine left alone, with the reasons, until it is dismissed", async () => {
    const { engine, downloads } = await listed(["completed", "paused", "failed"]);
    const user = userEvent.setup();
    await user.click(rowOf("file-1.bin"));
    await user.keyboard("{Control>}");
    await user.click(rowOf("file-2.bin"));
    await user.click(rowOf("file-3.bin"));
    await user.keyboard("{/Control}");

    await user.click(command("Resume"));

    const notice = await screen.findByRole("alert");
    expect(requestsOf(engine, "downloads.resume")).toEqual([{ ids: [1, 2, 3] }]);
    expect(notice).toHaveTextContent("Resume did nothing for 2 of 3 downloads:");
    expect(
      within(notice)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual(["file-1.bin is complete", "file-3.bin has failed"]);
    expect(said()).toContain("Resume: done for 1 download, nothing done for 2 downloads.");

    await user.click(within(notice).getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    await untilRead(downloads);
  });

  it("removes a download in every way there is to ask for it, and deletes a file in none of them unless its box was ticked", async () => {
    const { engine, downloads } = await listed([
      "completed",
      "completed",
      "completed",
      "completed",
      "completed",
    ]);
    const user = userEvent.setup();
    const answerYes = async () => {
      const dialog = await screen.findByRole("dialog");
      await user.click(within(dialog).getByRole("button", { name: /^Remove 1 download/ }));
      await waitFor(() => {
        expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      });
    };

    // By the button of the toolbar.
    await user.click(rowOf("file-5.bin"));
    await user.click(command("Remove"));
    expect(
      await screen.findByRole("dialog", { name: "Remove file-5.bin from the list?" }),
    ).toBeInTheDocument();
    expect(engine.count("downloads.remove")).toBe(0);
    await answerYes();
    await waitFor(() => {
      expect(requestsOf(engine, "downloads.remove").at(-1)).toEqual({
        ids: [5],
        delete_file: false,
      });
    });

    // By the Delete key, with the box ticked this once.
    await user.click(rowOf("file-4.bin"));
    await user.keyboard("{Delete}");
    await user.click(await screen.findByRole("checkbox"));
    await answerYes();
    await waitFor(() => {
      expect(requestsOf(engine, "downloads.remove").at(-1)).toEqual({
        ids: [4],
        delete_file: true,
      });
    });

    // By the menu of a row: the box is empty again, and nothing of the last time holds.
    fireEvent.contextMenu(rowOf("file-3.bin"), { clientX: 200, clientY: 100 });
    await user.click(screen.getByRole("menuitem", { name: "Remove" }));
    expect(await screen.findByRole("checkbox")).not.toBeChecked();
    await answerYes();
    await waitFor(() => {
      expect(requestsOf(engine, "downloads.remove").at(-1)).toEqual({
        ids: [3],
        delete_file: false,
      });
    });

    expect(engine.deletedFiles).toEqual([4]);
    expect(engine.count("downloads.remove")).toBe(3);
    await untilRead(downloads);
    expect(rows()).toHaveLength(2);
  });

  it("removes nothing when the question is answered with no", async () => {
    const { engine } = await listed(["completed", "paused"]);

    await userEvent.click(rowOf("file-1.bin"));
    await userEvent.click(command("Remove"));
    await userEvent.click(await screen.findByRole("checkbox"));
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(engine.count("downloads.remove")).toBe(0);
    expect(engine.deletedFiles).toEqual([]);
  });

  it("selects everything that is listed, says first how many a command is for, and walks the list for it", async () => {
    const states: DownloadState[] = Array.from({ length: 1300 }, (_, index) =>
      index % 13 === 0 ? "completed" : "paused",
    );
    const { engine, downloads } = await listed(states);

    await userEvent.click(screen.getByRole("button", { name: "Select all 1,300" }));
    expect(screen.getByText("All 1,300 selected")).toBeInTheDocument();
    expect(downloads.selection.state.getState().rows.size).toBe(0);
    // Nothing of them is at work or waits for a place.
    expect(command("Pause")).toHaveAccessibleDescription(
      "Pause does nothing for any download that is listed here.",
    );

    await userEvent.click(command("Stop"));
    const dialog = await screen.findByRole("dialog", { name: "Stop 1,200 downloads?" });
    expect(engine.count("downloads.stop")).toBe(0);
    await userEvent.click(within(dialog).getByRole("button", { name: "Stop 1,200 downloads" }));

    await waitFor(() => {
      expect(said()).toContain("Stop: done for 1,200 downloads.");
    });
    const told = requestsOf(engine, "downloads.stop").flatMap((params) => params.ids as number[]);
    expect(new Set(told).size).toBe(1200);
    expect(engine.row(2)?.state).toBe("stopped");
    expect(engine.row(1)?.state).toBe("completed");
    // The command is over with what it was for: nothing stays selected as a whole.
    expect(downloads.selection.state.getState().everything).toBe(false);
    expect(screen.queryByText(/selected$/)).not.toBeInTheDocument();
    await untilRead(downloads);
  });

  it("removes everything that is listed with the word about the files it was given, which is no unless the box was ticked", async () => {
    const states: DownloadState[] = Array.from({ length: 700 }, (_, index) =>
      index < 300 ? "completed" : "paused",
    );
    const { engine, downloads } = await listed(states);

    await userEvent.click(screen.getByRole("button", { name: "Select all 700" }));
    await userEvent.click(command("Remove"));
    const dialog = await screen.findByRole("dialog", {
      name: "Remove 700 downloads from the list?",
    });
    expect(
      within(dialog).getByRole("checkbox", {
        name: "Also delete the files of the 300 completed downloads from the disk",
      }),
    ).not.toBeChecked();
    await userEvent.click(within(dialog).getByRole("button", { name: "Remove 700 downloads" }));

    await waitFor(() => {
      expect(said()).toContain("Remove: done for 700 downloads.");
    });
    const removals = requestsOf(engine, "downloads.remove");
    expect(removals.length).toBeGreaterThan(1);
    expect(removals.every((params) => params.delete_file === false)).toBe(true);
    expect(engine.deletedFiles).toEqual([]);
    await untilRead(downloads);
    expect(await screen.findByRole("heading", { name: "No downloads yet" })).toBeInTheDocument();
  });

  it("clears the completed downloads, whatever is selected, and keeps every file", async () => {
    const { engine, downloads } = await listed(["completed", "paused", "completed", "failed"]);
    await userEvent.click(rowOf("file-2.bin"));

    await userEvent.click(await further("Clear completed"));
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    const dialog = await screen.findByRole("dialog", { name: "Clear 2 downloads from the list?" });
    expect(within(dialog).queryByRole("checkbox")).not.toBeInTheDocument();
    await userEvent.click(within(dialog).getByRole("button", { name: "Clear 2 downloads" }));

    await waitFor(() => {
      expect(requestsOf(engine, "downloads.remove")).toEqual([{ ids: [1, 3], delete_file: false }]);
    });
    expect(engine.deletedFiles).toEqual([]);
    await untilRead(downloads);
    expect(rows()).toHaveLength(2);
    // The download that was selected is still selected.
    expect([...downloads.selection.state.getState().rows.keys()]).toEqual([2]);
  });

  it("does not offer to clear the completed downloads where none is complete", async () => {
    const { engine } = await listed(["paused", "failed"]);

    const clear = await further("Clear completed");
    expect(clear).toHaveAttribute("aria-disabled", "true");
    expect(clear).toHaveAccessibleDescription("No download is complete.");
    // Asked all the same, it says why, and the menu stays for another choice.
    await userEvent.click(clear);
    expect(said()).toEqual(["No download is complete."]);
    expect(screen.getByRole("menu")).toBeInTheDocument();

    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(command("More")).toHaveFocus();
    expect(engine.count("downloads.remove")).toBe(0);
  });

  it("closes the menu of the further commands when its button is pressed again", async () => {
    await listed(["completed"]);
    const more = command("More");
    expect(more).toHaveAttribute("aria-expanded", "false");

    // What a screen reader's "expand" and "collapse" do: they press the button itself.
    fireEvent.click(more);
    expect(screen.getByRole("menu", { name: "More commands" })).toBeInTheDocument();
    expect(more).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(more);

    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(more).toHaveAttribute("aria-expanded", "false");
    expect(more).toHaveFocus();
  });

  it("copies the address of what is selected when it is asked to, and on no other occasion", async () => {
    const { engine, clipboard } = await listed(["paused", "completed", "queued"]);
    const user = userEvent.setup();
    await user.click(rowOf("file-3.bin"));
    await user.keyboard("{Control>}");
    await user.click(rowOf("file-1.bin"));
    await user.keyboard("{/Control}");
    await user.click(command("Pause"));
    expect(clipboard.written).toEqual([]);

    await user.click(await further("Copy address"));

    await waitFor(() => {
      expect(said()).toContain("Copied 2 addresses to the clipboard.");
    });
    expect(clipboard.written).toEqual([`${engine.row(3)?.url ?? ""}\n${engine.row(1)?.url ?? ""}`]);
  });

  it("says why an address could not be copied", async () => {
    const { clipboard } = await listed(["paused"]);
    clipboard.refuses = "Document is not focused.";

    await userEvent.click(rowOf("file-1.bin"));
    await userEvent.click(await further("Copy address"));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The address could not be copied. Document is not focused.",
    );
    expect(clipboard.written).toEqual([]);
  });

  it("offers the same commands in the menu of a row, and gives the keys back to the list", async () => {
    const { engine, downloads } = await listed(["downloading", "paused"]);

    fireEvent.contextMenu(rowOf("file-1.bin"), { clientX: 200, clientY: 100 });
    const menu = screen.getByRole("menu");
    expect(within(menu).getByRole("menuitem", { name: "Resume" })).toHaveAccessibleDescription(
      "Resume does nothing for a download that is at work.",
    );
    await userEvent.click(within(menu).getByRole("menuitem", { name: "Stop" }));

    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(screen.getByRole("grid")).toHaveFocus();
    await waitFor(() => {
      expect(requestsOf(engine, "downloads.stop")).toEqual([{ ids: [1] }]);
    });
    await untilRead(downloads);
  });

  it("offers no command while one is being carried out", async () => {
    const { engine, downloads } = await listed(["downloading", "downloading"]);
    const held = engine.hold("downloads.pause");
    await userEvent.click(rowOf("file-1.bin"));

    await userEvent.click(command("Pause"));
    await waitFor(() => {
      expect(held.waiting()).toBe(1);
    });

    for (const name of ["Start", "Pause", "Resume", "Stop", "Remove"]) {
      expect(command(name)).toHaveAccessibleDescription(
        "The last command is still being carried out.",
      );
    }
    await userEvent.click(command("Stop"));
    expect(engine.count("downloads.stop")).toBe(0);
    expect(await further("Copy address")).toHaveAccessibleDescription(
      "The last command is still being carried out.",
    );
    await userEvent.keyboard("{Escape}");

    act(() => {
      held.end();
    });
    await waitFor(() => {
      expect(command("Stop")).not.toHaveAttribute("aria-disabled");
    });
    await untilRead(downloads);
  });

  it("says the state a download that is followed has come to, and nothing of its numbers", async () => {
    const { engine, downloads } = await listed(["downloading", "downloading"]);
    await userEvent.click(rowOf("file-1.bin"));

    act(() => {
      engine.progress([[1, 4096, 2048, 1]]);
      engine.change(1, { state: "completed" });
      engine.change(2, { state: "failed" });
    });

    expect(await screen.findByText("file-1.bin: Completed")).toBeInTheDocument();
    // The other download is followed by nobody: its row says what there is to say.
    expect(said()).toEqual(["file-1.bin: Completed"]);
    await untilRead(downloads);
  });

  it("says why a row is not selected one by one while everything is selected", async () => {
    await listed(["paused", "paused"]);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Select all 2" }));

    await user.keyboard("{Control>}");
    await user.click(rowOf("file-1.bin"));
    await user.keyboard("{/Control}");

    expect(await screen.findByRole("alert")).toHaveTextContent(/selected as a whole/);
  });
});

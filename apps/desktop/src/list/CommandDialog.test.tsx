import type { DownloadState, DownloadSummary } from "@dlm/protocol";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { CommandDialog } from "./CommandDialog";
import type { Asked } from "./useCommands";

function row(id: number, state: DownloadState): DownloadSummary {
  return {
    id,
    url: `address-${String(id)}`,
    file_name: `file-${String(id)}.bin`,
    folder: "D:/Downloads",
    state,
    downloaded_size: 0,
    priority: "normal",
    range_support: "unknown",
    integrity: "pending",
    added_at: 1_796_124_000_000 + id,
  };
}

function renderDialog(asked: Asked | null) {
  const answers = { confirm: vi.fn(), cancel: vi.fn() };
  const view = render(
    <CommandDialog asked={asked} onConfirm={answers.confirm} onCancel={answers.cancel} />,
  );
  const ask = (next: Asked | null) => {
    view.rerender(
      <CommandDialog asked={next} onConfirm={answers.confirm} onCancel={answers.cancel} />,
    );
  };
  return { answers, ask };
}

const box = () => screen.queryByRole("checkbox");

describe("the question before a removal", () => {
  it("names the download, says what goes, and has the keys on the answer that changes nothing", () => {
    renderDialog({ kind: "remove", rows: [row(1, "paused")] });

    expect(
      screen.getByRole("dialog", { name: "Remove file-1.bin from the list?" }),
    ).toHaveAttribute("open");
    expect(screen.getByText("Its record is taken off the list.")).toBeInTheDocument();
    expect(
      screen.getByText(
        "What was fetched of a download that is not complete is deleted with its record.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel" })).toHaveFocus();
    // A download that is not complete has no file of its own to ask about.
    expect(box()).not.toBeInTheDocument();
  });

  it("asks about the file of a completed download in a box of its own, which begins empty", async () => {
    const { answers } = renderDialog({ kind: "remove", rows: [row(1, "completed")] });

    const files = screen.getByRole("checkbox", {
      name: "Also delete the file of the completed download from the disk",
    });
    expect(files).not.toBeChecked();
    expect(
      screen.getByText("Without this, every completed file stays where it is."),
    ).toBeInTheDocument();
    expect(screen.queryByText(/not complete is deleted/)).not.toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Remove 1 download" }));
    expect(answers.confirm).toHaveBeenCalledExactlyOnceWith(false);
  });

  it("says yes to the files only when their box was ticked, and its button says so", async () => {
    const { answers } = renderDialog({
      kind: "remove",
      rows: [row(1, "completed"), row(2, "completed"), row(3, "failed")],
    });
    expect(
      screen.getByRole("dialog", { name: "Remove 3 downloads from the list?" }),
    ).toBeInTheDocument();

    await userEvent.click(
      screen.getByRole("checkbox", {
        name: "Also delete the files of the 2 completed downloads from the disk",
      }),
    );
    await userEvent.click(
      screen.getByRole("button", { name: "Remove 3 downloads and delete 2 files" }),
    );

    expect(answers.confirm).toHaveBeenCalledExactlyOnceWith(true);
  });

  it("has an empty box again every time it is asked, whatever was ticked the time before", async () => {
    const question: Asked = { kind: "remove", rows: [row(1, "completed")] };
    const { answers, ask } = renderDialog(question);
    await userEvent.click(screen.getByRole("checkbox"));
    expect(screen.getByRole("checkbox")).toBeChecked();
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(answers.cancel).toHaveBeenCalled();
    ask(null);

    ask({ kind: "remove", rows: [row(2, "completed")] });

    expect(screen.getByRole("checkbox")).not.toBeChecked();
    await userEvent.click(screen.getByRole("button", { name: "Remove 1 download" }));
    expect(answers.confirm).toHaveBeenCalledExactlyOnceWith(false);
  });

  it("counts first where everything that is listed is to go, and asks about the files of the completed ones", async () => {
    const of = { group: "all", text: "" } as const;
    const { answers, ask } = renderDialog({
      kind: "remove_everything",
      of,
      count: null,
      completed: null,
    });
    expect(screen.getByText("Counting the downloads.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Remove/ })).not.toBeInTheDocument();

    ask({ kind: "remove_everything", of, count: 1200, completed: 30 });

    expect(
      screen.getByRole("dialog", { name: "Remove 1,200 downloads from the list?" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", {
        name: "Also delete the files of the 30 completed downloads from the disk",
      }),
    ).not.toBeChecked();
    await userEvent.click(screen.getByRole("button", { name: "Remove 1,200 downloads" }));
    expect(answers.confirm).toHaveBeenCalledExactlyOnceWith(false);
  });

  it("has nothing to say yes to where nothing is listed", () => {
    renderDialog({
      kind: "remove_everything",
      of: { group: "failed", text: "" },
      count: 0,
      completed: 0,
    });

    expect(screen.getByText("No download is listed here.")).toBeInTheDocument();
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["Close"]);
  });
});

describe("the question before the completed downloads are cleared", () => {
  it("says that their files stay, has no box for them, and never says yes to the files", async () => {
    const { answers, ask } = renderDialog({ kind: "clear_completed", count: null });
    expect(screen.getByText("Counting the downloads.")).toBeInTheDocument();

    ask({ kind: "clear_completed", count: 12 });

    expect(
      screen.getByRole("dialog", { name: "Clear 12 downloads from the list?" }),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "The records of the completed downloads are taken off the list. Their files stay where they are.",
      ),
    ).toBeInTheDocument();
    expect(box()).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Clear 12 downloads" }));
    expect(answers.confirm).toHaveBeenCalledExactlyOnceWith(false);
  });
});

describe("the question before a command for everything that is listed", () => {
  const of = { group: "all", text: "holiday" } as const;

  it("says first how many downloads the command is for", async () => {
    const { answers, ask } = renderDialog({
      kind: "everything",
      command: "pause",
      of,
      count: null,
    });
    expect(screen.getByRole("dialog", { name: "Pause" })).toBeInTheDocument();
    expect(screen.getByText("Counting the downloads.")).toBeInTheDocument();
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["Close"]);

    ask({ kind: "everything", command: "pause", of, count: 1000 });

    expect(screen.getByRole("dialog", { name: "Pause 1,000 downloads?" })).toBeInTheDocument();
    expect(
      screen.getByText("These are all the downloads listed here that Pause does something for."),
    ).toBeInTheDocument();
    expect(box()).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Pause 1,000 downloads" }));
    expect(answers.confirm).toHaveBeenCalledExactlyOnceWith(false);
  });

  it("has nothing to say yes to where the command would do nothing", () => {
    renderDialog({ kind: "everything", command: "resume", of, count: 0 });

    expect(
      screen.getByText("Resume does nothing for any download that is listed here."),
    ).toBeInTheDocument();
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["Close"]);
  });

  it("is closed while nothing is asked, and says no when it is left", async () => {
    const { answers, ask } = renderDialog(null);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    ask({ kind: "everything", command: "stop", of, count: 3 });
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(answers.cancel).toHaveBeenCalledTimes(1);
    expect(answers.confirm).not.toHaveBeenCalled();
  });
});

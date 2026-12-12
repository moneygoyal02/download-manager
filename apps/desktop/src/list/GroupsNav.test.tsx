import type { DownloadCounts } from "@dlm/protocol";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { GroupsNav } from "./GroupsNav";

const counts: DownloadCounts = {
  all: 100000,
  queued: 508,
  connecting: 54,
  downloading: 3,
  waiting_retry: 2,
  needs_attention: 7,
  paused: 1900,
  stopped: 31,
  verifying: 1,
  processing: 0,
  completed: 95018,
  failed: 2476,
};

function names(): (string | null)[] {
  return screen.getAllByRole("button").map((button) => button.textContent);
}

describe("the groups beside the list", () => {
  it("are seven, each with how many downloads the engine counted for its states", () => {
    render(
      <ul>
        <GroupsNav counts={counts} shown="all" onChoose={vi.fn()} />
      </ul>,
    );

    expect(screen.getByRole("button", { name: "All 100,000" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "At work 60" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Waiting 508" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Paused 1,931" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Waits for you 7" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Failed 2,476" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Completed 95,018" })).toBeInTheDocument();
    expect(screen.getAllByRole("button")).toHaveLength(7);
  });

  it("have their names and no numbers until the engine has counted", () => {
    render(
      <ul>
        <GroupsNav counts={null} shown="all" onChoose={vi.fn()} />
      </ul>,
    );

    expect(names()).toEqual([
      "All",
      "At work",
      "Waiting",
      "Paused",
      "Waits for you",
      "Failed",
      "Completed",
    ]);
  });

  it("mark the group the list shows, and none while another view is shown", () => {
    const { rerender } = render(
      <ul>
        <GroupsNav counts={counts} shown="paused" onChoose={vi.fn()} />
      </ul>,
    );
    expect(screen.getByRole("button", { name: "Paused 1,931" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(screen.getByRole("button", { name: "All 100,000" })).not.toHaveAttribute("aria-current");

    rerender(
      <ul>
        <GroupsNav counts={counts} shown={null} onChoose={vi.fn()} />
      </ul>,
    );
    for (const button of screen.getAllByRole("button")) {
      expect(button).not.toHaveAttribute("aria-current");
    }
  });

  it("say which group was chosen", async () => {
    const chosen = vi.fn();
    render(
      <ul>
        <GroupsNav counts={counts} shown="all" onChoose={chosen} />
      </ul>,
    );

    await userEvent.click(screen.getByRole("button", { name: "Failed 2,476" }));

    expect(chosen).toHaveBeenCalledExactlyOnceWith("failed");
  });
});

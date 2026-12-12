import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { CommandBar } from "./CommandBar";
import type { Action, Offer } from "./offers";

/** Every command offered, but those that are named with the reason they are not. */
function offersBut(notOffered: Partial<Record<Action, string>> = {}): { [A in Action]: Offer } {
  const offer = (action: Action): Offer => {
    const why = notOffered[action];
    return why === undefined ? { offered: true, why: null } : { offered: false, why };
  };
  return {
    start: offer("start"),
    pause: offer("pause"),
    resume: offer("resume"),
    stop: offer("stop"),
    remove: offer("remove"),
    copy: offer("copy"),
    clear_completed: offer("clear_completed"),
  };
}

function renderBar(given: Partial<Parameters<typeof CommandBar>[0]> = {}) {
  const asked = { run: vi.fn(), more: vi.fn(), selectAll: vi.fn(), clear: vi.fn() };
  render(
    <CommandBar
      offers={offersBut()}
      onRun={asked.run}
      onMore={asked.more}
      moreIsOpen={false}
      selected={0}
      everything={false}
      matching={12345}
      onSelectAll={asked.selectAll}
      onClear={asked.clear}
      {...given}
    />,
  );
  const toolbar = screen.getByRole("toolbar", { name: "Commands for downloads" });
  return { asked, toolbar };
}

describe("the commands above the list", () => {
  it("are a toolbar of buttons: one for each command that is used most, and one for the others", async () => {
    const { asked, toolbar } = renderBar();

    expect(
      within(toolbar)
        .getAllByRole("button")
        .map((button) => button.textContent),
    ).toEqual(["Start", "Pause", "Resume", "Stop", "Remove", "More"]);

    await userEvent.click(within(toolbar).getByRole("button", { name: "Pause" }));
    expect(asked.run).toHaveBeenCalledExactlyOnceWith("pause");
  });

  it("ask for the other commands as a menu below their button, which says whether it is open", async () => {
    const { asked, toolbar } = renderBar();
    const more = within(toolbar).getByRole("button", { name: "More" });
    expect(more).toHaveAttribute("aria-haspopup", "menu");
    expect(more).toHaveAttribute("aria-expanded", "false");

    await userEvent.click(more);

    // At the lower left corner of the button, which a document without a layout has at 0, 0.
    expect(asked.more).toHaveBeenCalledExactlyOnceWith({ x: 0, y: 0 });
    expect(asked.run).not.toHaveBeenCalled();
  });

  it("say that the menu of the other commands is open while it is", () => {
    const { toolbar } = renderBar({ moreIsOpen: true });

    expect(within(toolbar).getByRole("button", { name: "More" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
  });

  it("leave a command that is not offered a button that can be reached, mark it, and say why", async () => {
    const why = "Pause does nothing for a download that is complete.";
    const { asked, toolbar } = renderBar({ offers: offersBut({ pause: why }) });
    const pause = within(toolbar).getByRole("button", { name: "Pause" });

    expect(pause).toHaveAttribute("aria-disabled", "true");
    expect(pause).toHaveAccessibleDescription(why);
    expect(pause).toHaveAttribute("title", why);
    // It is a button like the others: whoever asks it is told why, by the one who carries out.
    expect(pause).not.toBeDisabled();
    await userEvent.click(pause);
    expect(asked.run).toHaveBeenCalledExactlyOnceWith("pause");

    const start = within(toolbar).getByRole("button", { name: "Start" });
    expect(start).not.toHaveAttribute("aria-disabled");
    expect(start).not.toHaveAccessibleDescription();
  });

  it("are one stop for the Tab key, and the arrows, Home and End move among them", async () => {
    const { toolbar } = renderBar({ selected: 2 });
    const button = (name: string) => within(toolbar).getByRole("button", { name });

    await userEvent.tab();
    expect(button("Start")).toHaveFocus();
    await userEvent.keyboard("{ArrowRight}{ArrowRight}");
    expect(button("Resume")).toHaveFocus();
    await userEvent.keyboard("{End}");
    expect(button("More")).toHaveFocus();
    await userEvent.keyboard("{ArrowRight}");
    expect(button("Start")).toHaveFocus();
    await userEvent.keyboard("{ArrowLeft}");
    expect(button("More")).toHaveFocus();
    await userEvent.keyboard("{Home}{ArrowRight}");
    expect(button("Pause")).toHaveFocus();

    // The Tab key leaves the toolbar, and comes back to the button it left.
    await userEvent.tab();
    expect(screen.getByRole("button", { name: "Select all 12,345" })).toHaveFocus();
    await userEvent.tab({ shift: true });
    expect(button("Pause")).toHaveFocus();
  });

  it("say what is selected, and offer to select everything that is listed or nothing", async () => {
    const { asked } = renderBar({ selected: 3 });

    expect(screen.getByText("3 selected")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Select all 12,345" }));
    expect(asked.selectAll).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Clear selection" }));
    expect(asked.clear).toHaveBeenCalledTimes(1);
  });

  it("say that everything is selected, with how many that is, and offer no more", () => {
    renderBar({ everything: true });

    expect(screen.getByText("All 12,345 selected")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Select all/ })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Clear selection" })).toBeInTheDocument();
  });

  it("offer neither while nothing is selected and nothing is listed", () => {
    renderBar({ matching: 0 });

    expect(screen.queryByText(/selected$/)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Select all/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Clear selection" })).not.toBeInTheDocument();
  });
});

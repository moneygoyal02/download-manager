import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { CommandMenu } from "./CommandMenu";
import { MORE_ACTIONS, ROW_ACTIONS, type Action, type Offer } from "./offers";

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

function renderMenu(given: Partial<Parameters<typeof CommandMenu>[0]> = {}) {
  const asked = { run: vi.fn(), close: vi.fn() };
  const view = render(
    <CommandMenu
      at={{ x: 300, y: 200 }}
      label="Commands for the selected downloads"
      rows={ROW_ACTIONS}
      offers={offersBut()}
      onRun={asked.run}
      onClose={asked.close}
      {...given}
    />,
  );
  return { asked, ...view };
}

describe("a menu of commands", () => {
  it("is not there until it is asked for", () => {
    renderMenu({ at: null });

    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
  });

  it("offers the commands it is given under the name it is given", () => {
    renderMenu({ label: "More commands", rows: MORE_ACTIONS });

    expect(screen.getByRole("menu", { name: "More commands" })).toBeInTheDocument();
    expect(screen.getAllByRole("menuitem").map((item) => item.textContent)).toEqual([
      "Copy address",
      "Clear completed",
    ]);
    expect(screen.queryByRole("separator")).not.toBeInTheDocument();
  });

  it("is a menu of the commands of a row, in groups, with the keys on its first", () => {
    renderMenu();

    const menu = screen.getByRole("menu", { name: "Commands for the selected downloads" });
    expect(screen.getAllByRole("menuitem").map((item) => item.textContent)).toEqual([
      "Start",
      "Pause",
      "Resume",
      "Stop",
      "Remove",
      "Copy address",
    ]);
    expect(screen.getAllByRole("separator")).toHaveLength(2);
    expect(screen.getByRole("menuitem", { name: "Start" })).toHaveFocus();
    // Where it was asked for; the style sheet keeps it inside the window.
    expect(menu.style.getPropertyValue("--menu-x")).toBe("300px");
    expect(menu.style.getPropertyValue("--menu-y")).toBe("200px");
  });

  it("moves the keys among its commands with the arrows, Home and End", async () => {
    renderMenu();
    const item = (name: string) => screen.getByRole("menuitem", { name });

    await userEvent.keyboard("{ArrowDown}{ArrowDown}");
    expect(item("Resume")).toHaveFocus();
    await userEvent.keyboard("{End}");
    expect(item("Copy address")).toHaveFocus();
    await userEvent.keyboard("{ArrowDown}");
    expect(item("Start")).toHaveFocus();
    await userEvent.keyboard("{ArrowUp}");
    expect(item("Copy address")).toHaveFocus();
    await userEvent.keyboard("{Home}");
    expect(item("Start")).toHaveFocus();
  });

  it("does what was chosen and goes", async () => {
    const { asked } = renderMenu();

    await userEvent.keyboard("{ArrowDown}{Enter}");

    expect(asked.run).toHaveBeenCalledExactlyOnceWith("pause");
    expect(asked.close).toHaveBeenCalledTimes(1);
  });

  it("says why a command is not offered, and stays when such a command is chosen", async () => {
    const why = "Resume does nothing for a download that is at work.";
    const { asked } = renderMenu({ offers: offersBut({ resume: why }) });
    const resume = screen.getByRole("menuitem", { name: "Resume" });

    expect(resume).toHaveAttribute("aria-disabled", "true");
    expect(resume).toHaveAccessibleDescription(why);

    await userEvent.click(resume);
    // The one who carries out says why; the menu is still there for another choice.
    expect(asked.run).toHaveBeenCalledExactlyOnceWith("resume");
    expect(asked.close).not.toHaveBeenCalled();
  });

  it("goes at Escape, at the Tab key and at a click beside it, and does nothing", async () => {
    const { asked, container } = renderMenu();

    await userEvent.keyboard("{Escape}");
    expect(asked.close).toHaveBeenCalledTimes(1);
    await userEvent.keyboard("{Tab}");
    expect(asked.close).toHaveBeenCalledTimes(2);
    const beside = container.querySelector("[aria-hidden=true]");
    if (beside === null) {
      throw new Error("nothing lies beside the menu");
    }
    fireEvent.mouseDown(beside);
    expect(asked.close).toHaveBeenCalledTimes(3);
    expect(asked.run).not.toHaveBeenCalled();
  });
});

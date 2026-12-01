import type { Settings } from "@dlm/protocol";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { SettingsDialog } from "./SettingsDialog";

const settings: Settings = { general: { theme: "system", close_button: "tray" } };

function renderDialog(overrides: Partial<Parameters<typeof SettingsDialog>[0]> = {}) {
  const onChange = vi.fn();
  const onClose = vi.fn();
  render(
    <SettingsDialog
      open
      settings={settings}
      error={null}
      onChange={onChange}
      onClose={onClose}
      {...overrides}
    />,
  );
  return { onChange, onClose };
}

describe("SettingsDialog", () => {
  it("is a labelled dialog that shows the current settings", () => {
    renderDialog();

    expect(screen.getByRole("dialog", { name: "Settings" })).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Follow the system" })).toBeChecked();
    expect(screen.getByRole("radio", { name: "Dark" })).not.toBeChecked();
    expect(screen.getByRole("radio", { name: "Keep running in the tray" })).toBeChecked();
  });

  it("groups each setting's options under its own name", () => {
    renderDialog();

    expect(screen.getByRole("group", { name: "Theme" })).toBeInTheDocument();
    expect(screen.getByRole("group", { name: "When the window is closed" })).toBeInTheDocument();
  });

  it("asks for exactly the change the user made", async () => {
    const { onChange } = renderDialog();

    await userEvent.click(screen.getByRole("radio", { name: "Dark" }));
    await userEvent.click(screen.getByRole("radio", { name: "Quit the application" }));

    expect(onChange).toHaveBeenNthCalledWith(1, { general: { theme: "dark" } });
    expect(onChange).toHaveBeenNthCalledWith(2, { general: { close_button: "quit" } });
  });

  it("does not move a selection by itself: it shows what it is given", async () => {
    renderDialog();

    await userEvent.click(screen.getByRole("radio", { name: "Dark" }));

    expect(screen.getByRole("radio", { name: "Follow the system" })).toBeChecked();
  });

  it("offers no controls before the engine has reported settings", () => {
    renderDialog({ settings: null });

    expect(screen.queryByRole("radio")).not.toBeInTheDocument();
    expect(screen.getByText(/not available until the engine has answered/)).toBeInTheDocument();
  });

  it("announces a failed change", () => {
    renderDialog({ error: "internal error (reference 000001)" });

    expect(screen.getByRole("alert")).toHaveTextContent(
      "The change could not be saved. internal error (reference 000001)",
    );
  });

  it("closes from its button", async () => {
    const { onClose } = renderDialog();

    await userEvent.click(screen.getByRole("button", { name: "Close" }));

    expect(onClose).toHaveBeenCalledOnce();
  });
});

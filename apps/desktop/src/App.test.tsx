import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { EngineConnection } from "./bridge/engine";
import { createAppStore } from "./state/appStore";
import { FakeEngine } from "./test/fakeEngine";
import { resolveTheme } from "./theme";

function renderApp(engine = new FakeEngine()) {
  const store = createAppStore(new EngineConnection(engine, { name: "test", version: "1" }));
  const shell = { frontendReady: vi.fn(() => Promise.resolve()) };
  render(<App store={store} shell={shell} interfaceVersion="0.1.0" />);
  return { engine, store, shell };
}

function pretendTheSystemPrefers(dark: boolean) {
  vi.stubGlobal(
    "matchMedia",
    vi.fn(() => ({ matches: dark, addEventListener: vi.fn(), removeEventListener: vi.fn() })),
  );
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("App", () => {
  it("says plainly that there is no download engine yet, and shows no sample data", async () => {
    renderApp();

    expect(screen.getByRole("heading", { name: "No downloads yet" })).toBeInTheDocument();
    expect(screen.getByText(/download engine is not part of this build yet/)).toBeInTheDocument();
    expect(screen.queryByRole("table")).not.toBeInTheDocument();
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    await screen.findByText(/Engine: connected/);
  });

  it("reports the connection in the status bar and tells the shell when it is ready", async () => {
    const { shell } = renderApp();

    expect(screen.getByRole("status")).toHaveTextContent("Engine: connecting");
    await waitFor(() => {
      expect(screen.getByRole("status")).toHaveTextContent(
        "Engine: connected, version 9.9.9, protocol 1",
      );
    });
    await waitFor(() => {
      expect(shell.frontendReady).toHaveBeenCalled();
    });
  });

  it("shows why the engine is unavailable instead of pretending to work", async () => {
    const engine = new FakeEngine();
    engine.unreachable = true;
    renderApp(engine);

    await waitFor(() => {
      expect(screen.getByRole("status")).toHaveTextContent(
        "Engine: unavailable. the shell did not answer",
      );
    });
  });

  it("shows what the engine reported in the diagnostics view", async () => {
    renderApp();
    await screen.findByText(/Engine: connected/);

    await userEvent.click(screen.getByRole("button", { name: "Diagnostics" }));

    const panel = screen.getByRole("region", { name: "Diagnostics" });
    expect(within(panel).getByText("/data/dlm.sqlite3")).toBeInTheDocument();
    expect(within(panel).getByText("settings")).toBeInTheDocument();
    expect(within(panel).getByText("9.9.9")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Diagnostics" })).toHaveAttribute(
      "aria-current",
      "page",
    );
  });

  it("changes the theme through the engine and applies what the engine confirmed", async () => {
    pretendTheSystemPrefers(false);
    const { engine } = renderApp();
    await screen.findByText(/Engine: connected/);
    expect(document.documentElement.dataset.theme).toBe("light");

    await userEvent.click(screen.getByRole("button", { name: "Settings" }));
    await userEvent.click(screen.getByRole("radio", { name: "Dark" }));

    await waitFor(() => {
      expect(document.documentElement.dataset.theme).toBe("dark");
    });
    expect(engine.settings.general.theme).toBe("dark");
    expect(screen.getByRole("radio", { name: "Dark" })).toBeChecked();
  });

  it("follows the system theme while the setting says so", async () => {
    pretendTheSystemPrefers(true);
    renderApp();

    await screen.findByText(/Engine: connected/);

    expect(document.documentElement.dataset.theme).toBe("dark");
  });
});

describe("resolveTheme", () => {
  it("uses the explicit choice, and the system only when asked to", () => {
    expect(resolveTheme("light", true)).toBe("light");
    expect(resolveTheme("dark", false)).toBe("dark");
    expect(resolveTheme("system", true)).toBe("dark");
    expect(resolveTheme("system", false)).toBe("light");
  });
});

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
  const shell = {
    frontendReady: vi.fn(() => Promise.resolve()),
    reload: vi.fn(() => Promise.resolve()),
  };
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
  it("says plainly that the window cannot show downloads yet, and shows no sample data", async () => {
    renderApp();

    expect(screen.getByRole("heading", { name: "No downloads yet" })).toBeInTheDocument();
    expect(screen.getByText(/this window cannot add or show downloads yet/)).toBeInTheDocument();
    // Until step 11 of Phase 5A the program had no download engine, and the page said so.
    expect(screen.queryByText(/not part of this build/)).not.toBeInTheDocument();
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
    expect(within(panel).getByText("settings, downloads")).toBeInTheDocument();
    expect(within(panel).getByText("9.9.9")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Diagnostics" })).toHaveAttribute(
      "aria-current",
      "page",
    );
  });

  /** The value the diagnostics panel shows beside a label. */
  function valueOf(panel: HTMLElement, label: string): string | null {
    const term = within(panel).queryByText(label, { selector: "dt" });
    return term?.nextElementSibling?.textContent ?? null;
  }

  async function openDiagnostics(engine: FakeEngine): Promise<HTMLElement> {
    renderApp(engine);
    await screen.findByText(/Engine: connected/);
    await userEvent.click(screen.getByRole("button", { name: "Diagnostics" }));
    return screen.getByRole("region", { name: "Diagnostics" });
  }

  it("reports the download engine: that it is there, its mode, and whether sign-ins are kept", async () => {
    const panel = await openDiagnostics(new FakeEngine());

    expect(valueOf(panel, "Download engine")).toBe("Part of this program");
    expect(valueOf(panel, "Resource mode")).toBe("Balanced");
    expect(valueOf(panel, "Sign-ins of downloads")).toBe(
      "Stored on this computer, sealed for your user account",
    );
    // Its database was in order: nothing is said of one that was moved aside.
    expect(valueOf(panel, "Earlier database, moved aside")).toBeNull();
    expect(within(panel).queryByRole("note")).not.toBeInTheDocument();
  });

  it("shows the mode the engine says it is in, and not one of its own", async () => {
    const engine = new FakeEngine();
    engine.info = { ...engine.info, mode: "economy", credentials_kept: false };
    const panel = await openDiagnostics(engine);

    expect(valueOf(panel, "Resource mode")).toBe("Economy");
    expect(valueOf(panel, "Sign-ins of downloads")).toBe(
      "Not stored on this system: held in memory until the engine stops",
    );
  });

  it("does not invent a download engine for an engine that reports none", async () => {
    const engine = new FakeEngine();
    engine.info = {
      engine_version: "9.9.9",
      protocol: 1,
      capabilities: ["settings"],
      schema_version: 1,
      paths: engine.info.paths,
    };
    const panel = await openDiagnostics(engine);

    expect(valueOf(panel, "Capabilities")).toBe("settings");
    expect(valueOf(panel, "Download engine")).toBe("Not part of this program");
    // What such an engine leaves out is left out here: no mode and no word on sign-ins.
    expect(valueOf(panel, "Resource mode")).toBeNull();
    expect(valueOf(panel, "Sign-ins of downloads")).toBeNull();
  });

  it("says where a database was moved to, when the engine moved one aside at its start", async () => {
    const engine = new FakeEngine();
    const aside = `${engine.info.paths.database_file}.damaged-1`;
    engine.info = { ...engine.info, database_moved_aside: aside };
    const panel = await openDiagnostics(engine);

    expect(valueOf(panel, "Earlier database, moved aside")).toBe(aside);
    expect(within(panel).getByRole("note")).toHaveTextContent(
      /could not read its database when it started.*Downloaded files are where they were/,
    );
  });

  it("offers to load the interface again, and asks the shell for it and nobody else", async () => {
    const { engine, shell } = renderApp();
    await screen.findByText(/Engine: connected/);
    await userEvent.click(screen.getByRole("button", { name: "Diagnostics" }));
    const asked = engine.requests.length;

    await userEvent.click(screen.getByRole("button", { name: "Load the interface again" }));

    expect(shell.reload).toHaveBeenCalledTimes(1);
    // The engine is not told: what it is doing goes on.
    expect(engine.requests.length).toBe(asked);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("offers it also when the engine could not be reached, and says why it failed if it does", async () => {
    const engine = new FakeEngine();
    engine.unreachable = true;
    const { shell } = renderApp(engine);
    shell.reload.mockRejectedValueOnce(new Error("the window is gone"));
    await screen.findByText(/Engine: unavailable/);
    await userEvent.click(screen.getByRole("button", { name: "Diagnostics" }));

    await userEvent.click(screen.getByRole("button", { name: "Load the interface again" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The interface could not be loaded again. the window is gone",
    );
    // A second try that works takes the complaint away.
    await userEvent.click(screen.getByRole("button", { name: "Load the interface again" }));
    await waitFor(() => {
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    });
    expect(shell.reload).toHaveBeenCalledTimes(2);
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

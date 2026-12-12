import { useEffect, useState } from "react";
import { useStore } from "zustand";

import type { ShellBridge } from "./bridge/shell";
import { DiagnosticsPanel } from "./components/DiagnosticsPanel";
import { DownloadsSummary } from "./components/DownloadsSummary";
import { SettingsDialog } from "./components/SettingsDialog";
import type { AppStore, EngineStatus } from "./state/appStore";
import type { DownloadsData } from "./state/downloadsData";
import { strings } from "./strings";
import { useAppliedTheme } from "./theme";

type View = "downloads" | "diagnostics";
const VIEWS: readonly View[] = ["downloads", "diagnostics"];

export interface AppProps {
  store: AppStore;
  /** What the page holds of the downloads. It is started here, once the engine has answered. */
  downloads: DownloadsData;
  shell: Pick<ShellBridge, "frontendReady" | "reload">;
  interfaceVersion: string;
}

/**
 * The window's whole interface for now: a basic layout, the two settings that already have an
 * effect, diagnostics, and in the status bar how many downloads are at work and how many wait.
 * The list of the downloads is the next step of Phase 5B.
 */
export function App({ store, downloads, shell, interfaceVersion }: AppProps) {
  const engine = useStore(store, (state) => state.engine);
  const settings = useStore(store, (state) => state.settings);
  const settingsError = useStore(store, (state) => state.settingsError);
  const [view, setView] = useState<View>("downloads");
  const [settingsOpen, setSettingsOpen] = useState(false);

  useEffect(() => {
    void store
      .getState()
      .start()
      .then(() => {
        // The downloads are followed from here on, while the page can be seen. Where the
        // engine cannot be followed, the data says so for itself.
        void downloads.start();
        return shell.frontendReady();
      })
      .catch(() => {
        // The shell only records timing; the interface works without it.
      });
  }, [store, downloads, shell]);

  useAppliedTheme(settings?.general.theme ?? "system");

  return (
    <div className="flex h-full flex-col bg-surface text-content">
      <header className="flex items-center gap-2 border-b border-line px-3 py-2">
        <h1 className="text-base font-semibold">{strings.views[view]}</h1>
        <button
          type="button"
          className="ml-auto rounded border border-line px-3 py-1"
          onClick={() => {
            setSettingsOpen(true);
          }}
        >
          {strings.toolbar.settings}
        </button>
      </header>

      <div className="flex min-h-0 flex-1">
        <nav aria-label={strings.views.label} className="w-44 shrink-0 border-r border-line p-2">
          <ul className="flex flex-col gap-1">
            {VIEWS.map((candidate) => (
              <li key={candidate}>
                <button
                  type="button"
                  aria-current={candidate === view ? "page" : undefined}
                  className="w-full rounded px-2 py-1 text-left aria-[current=page]:bg-surface-muted aria-[current=page]:font-semibold"
                  onClick={() => {
                    setView(candidate);
                  }}
                >
                  {strings.views[candidate]}
                </button>
              </li>
            ))}
          </ul>
        </nav>

        <main className="min-w-0 flex-1 overflow-auto p-4">
          {view === "downloads" ? (
            <section aria-labelledby="downloads-empty-heading" className="max-w-xl">
              <h2 id="downloads-empty-heading" className="text-lg font-semibold">
                {strings.downloads.emptyHeading}
              </h2>
              <p className="mt-2 text-content-muted">{strings.downloads.emptyBody}</p>
            </section>
          ) : (
            <DiagnosticsPanel
              engine={engine}
              interfaceVersion={interfaceVersion}
              onReload={() => shell.reload()}
            />
          )}
        </main>
      </div>

      <footer className="flex items-center gap-3 border-t border-line px-3 py-1 text-xs text-content-muted">
        {/* The counts and the rate change many times a minute, and are not announced: only
            the state of the engine is (docs/phase-5b-plan.md, section 4.11). */}
        <DownloadsSummary counts={downloads.counts} progress={downloads.progress} />
        <span role="status" className="ml-auto">
          {describeStatus(engine)}
        </span>
      </footer>

      <SettingsDialog
        open={settingsOpen}
        settings={settings}
        error={settingsError}
        onChange={(patch) => {
          void store.getState().updateSettings(patch);
        }}
        onClose={() => {
          setSettingsOpen(false);
        }}
      />
    </div>
  );
}

function describeStatus(engine: EngineStatus): string {
  switch (engine.phase) {
    case "connecting":
      return strings.status.connecting;
    case "connected":
      return strings.status.connected(engine.info.engine_version, engine.hello.protocol);
    case "unavailable":
      return strings.status.unavailable(engine.message);
  }
}

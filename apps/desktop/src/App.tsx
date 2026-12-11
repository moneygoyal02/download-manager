import { useEffect, useState } from "react";
import { useStore } from "zustand";

import type { ShellBridge } from "./bridge/shell";
import { DiagnosticsPanel } from "./components/DiagnosticsPanel";
import { SettingsDialog } from "./components/SettingsDialog";
import type { AppStore, EngineStatus } from "./state/appStore";
import { strings } from "./strings";
import { useAppliedTheme } from "./theme";

type View = "downloads" | "diagnostics";
const VIEWS: readonly View[] = ["downloads", "diagnostics"];

export interface AppProps {
  store: AppStore;
  shell: Pick<ShellBridge, "frontendReady" | "reload">;
  interfaceVersion: string;
}

/**
 * The window's whole interface for now: a basic layout, the two settings that already have an
 * effect, and diagnostics. The download list arrives with the engine.
 */
export function App({ store, shell, interfaceVersion }: AppProps) {
  const engine = useStore(store, (state) => state.engine);
  const settings = useStore(store, (state) => state.settings);
  const settingsError = useStore(store, (state) => state.settingsError);
  const [view, setView] = useState<View>("downloads");
  const [settingsOpen, setSettingsOpen] = useState(false);

  useEffect(() => {
    void store
      .getState()
      .start()
      .then(() => shell.frontendReady())
      .catch(() => {
        // The shell only records timing; the interface works without it.
      });
  }, [store, shell]);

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

      <footer role="status" className="border-t border-line px-3 py-1 text-xs text-content-muted">
        {describeStatus(engine)}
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

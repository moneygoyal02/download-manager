import { useEffect, useMemo, useState } from "react";
import { useStore } from "zustand";

import { createClipboard, type Clipboard } from "./bridge/clipboard";
import type { ShellBridge } from "./bridge/shell";
import { DiagnosticsPanel } from "./components/DiagnosticsPanel";
import { SettingsDialog } from "./components/SettingsDialog";
import { StatusBar } from "./components/StatusBar";
import { shownColumns } from "./list/columns";
import { DownloadsView } from "./list/DownloadsView";
import { GroupsNav } from "./list/GroupsNav";
import { SearchField } from "./list/SearchField";
import type { AppStore } from "./state/appStore";
import type { DownloadsData } from "./state/downloadsData";
import { strings } from "./strings";
import { useAppliedTheme } from "./theme";

type View = "downloads" | "diagnostics";

export interface AppProps {
  store: AppStore;
  /** What the page holds of the downloads. It is started here, once the engine has answered. */
  downloads: DownloadsData;
  shell: Pick<ShellBridge, "frontendReady" | "reload">;
  interfaceVersion: string;
  /** The clipboard an address is copied to. Left out: the one the document offers. */
  clipboard?: Clipboard;
  /** How high the list is, in pixels, where it is told and not measured: a test has no layout. */
  listHeight?: number;
}

/**
 * The window's interface: the downloads on record as a list, with the groups of their states
 * beside it, a search above it and the commands for what is selected; the two settings that
 * already have an effect; diagnostics; and in the status bar how many downloads are at work,
 * their rate, and the mode of the engine. Adding a download and its details are the next steps
 * of Phase 5B.
 */
export function App({
  store,
  downloads,
  shell,
  interfaceVersion,
  clipboard,
  listHeight,
}: AppProps) {
  const engine = useStore(store, (state) => state.engine);
  const settings = useStore(store, (state) => state.settings);
  const settingsError = useStore(store, (state) => state.settingsError);
  const group = useStore(downloads.list.window, (state) => state.query.group);
  const counts = useStore(downloads.counts.state, (state) => state.counts);
  const [view, setView] = useState<View>("downloads");
  const [settingsOpen, setSettingsOpen] = useState(false);
  // Which columns are shown, in which order and how wide, is what the interface remembers; a
  // column it has not remembered stands where the page places it.
  const remembered = settings?.interface?.columns;
  const columns = useMemo(() => shownColumns(remembered), [remembered]);
  const theClipboard = useMemo(() => clipboard ?? createClipboard(), [clipboard]);

  useEffect(() => {
    void store
      .getState()
      .start()
      .then(() => {
        // What the interface remembers of the sort is put to the list before the list is read,
        // so that it is read once.
        const sorted = store.getState().settings?.interface;
        if (sorted !== undefined) {
          downloads.list.setQuery({
            ...(sorted.sort === undefined ? {} : { sort: sorted.sort }),
            ...(sorted.order === undefined ? {} : { order: sorted.order }),
          });
        }
        // The downloads are followed from here on, while the page can be seen. Where the
        // engine cannot be followed, the list says so for itself.
        void downloads.start();
        return shell.frontendReady();
      })
      .catch(() => {
        // The shell only records timing; the interface works without it.
      });
  }, [store, downloads, shell]);

  useAppliedTheme(settings?.general.theme ?? "system");

  // The mode is a setting of the engine, and every change of it arrives with the settings.
  const mode =
    settings?.engine?.mode ?? (engine.phase === "connected" ? engine.info.mode : undefined);

  return (
    <div className="flex h-full flex-col bg-surface text-content">
      <header className="flex items-center gap-3 border-b border-line px-3 py-2">
        <h1 className="text-base font-semibold">{strings.views[view]}</h1>
        <div className="ml-auto flex items-center gap-2">
          {view === "downloads" && <SearchField list={downloads.list} />}
          <button
            type="button"
            className="rounded border border-line px-3 py-1"
            onClick={() => {
              setSettingsOpen(true);
            }}
          >
            {strings.toolbar.settings}
          </button>
        </div>
      </header>

      <div className="flex min-h-0 flex-1">
        <nav
          aria-label={strings.views.label}
          className="w-48 shrink-0 overflow-auto border-r border-line p-2"
        >
          <ul className="flex flex-col gap-1">
            <GroupsNav
              counts={counts}
              shown={view === "downloads" ? group : null}
              onChoose={(chosen) => {
                downloads.list.setQuery({ group: chosen });
                setView("downloads");
              }}
            />
            <li className="mt-2 border-t border-line pt-2">
              <button
                type="button"
                aria-current={view === "diagnostics" ? "page" : undefined}
                className="w-full rounded px-2 py-1 text-left aria-[current=page]:bg-surface-muted aria-[current=page]:font-semibold"
                onClick={() => {
                  setView("diagnostics");
                }}
              >
                {strings.views.diagnostics}
              </button>
            </li>
          </ul>
        </nav>

        <main className="flex min-h-0 min-w-0 flex-1 flex-col">
          {view === "downloads" ? (
            <DownloadsView
              downloads={downloads}
              columns={columns}
              clipboard={theClipboard}
              {...(listHeight === undefined ? {} : { tableHeight: listHeight })}
            />
          ) : (
            <div className="min-h-0 flex-1 overflow-auto p-4">
              <DiagnosticsPanel
                engine={engine}
                interfaceVersion={interfaceVersion}
                onReload={() => shell.reload()}
              />
            </div>
          )}
        </main>
      </div>

      <StatusBar
        engine={engine}
        mode={mode}
        counts={downloads.counts}
        progress={downloads.progress}
      />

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

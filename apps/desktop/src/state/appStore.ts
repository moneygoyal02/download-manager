import type { EngineInfo, HelloResult, Settings, SettingsPatch } from "@dlm/protocol";
import { createStore, type StoreApi } from "zustand/vanilla";

import type { EngineConnection } from "../bridge/engine";

export type EngineStatus =
  | { phase: "connecting" }
  | { phase: "connected"; hello: HelloResult; info: EngineInfo }
  | { phase: "unavailable"; message: string };

export interface AppState {
  engine: EngineStatus;
  /** The settings as the engine last reported them. `null` until it has answered. */
  settings: Settings | null;
  /** Why the last settings change failed, if it did. */
  settingsError: string | null;

  /** Connects to the engine and loads the first state. Safe to call more than once. */
  start(): Promise<void>;
  /** Asks the engine to change settings. The store shows only what the engine confirms. */
  updateSettings(patch: SettingsPatch): Promise<void>;
}

export type AppStore = StoreApi<AppState>;

export function createAppStore(connection: EngineConnection): AppStore {
  let starting: Promise<void> | null = null;

  return createStore<AppState>()((set) => ({
    engine: { phase: "connecting" },
    settings: null,
    settingsError: null,

    start() {
      starting ??= (async () => {
        const listeners: (() => void)[] = [];
        try {
          const hello = await connection.connect();
          const [info, settings] = await Promise.all([
            connection.call("engine.info"),
            connection.call("settings.get"),
          ]);
          listeners.push(
            await connection.on("settings.changed", (changed) => {
              set({ settings: changed, settingsError: null });
            }),
          );
          // The engine dropped events that were meant for this page: a change of the settings
          // may have been among them, so they are read again (docs/api.md, section 1.11).
          listeners.push(
            await connection.on("events.lost", () => {
              connection.call("settings.get").then(
                (again) => {
                  set({ settings: again, settingsError: null });
                },
                () => {
                  // What is held stays; the next change of a setting is told as ever.
                },
              );
            }),
          );
          set({ engine: { phase: "connected", hello, info }, settings });
        } catch (error) {
          // A start that failed half way leaves nothing behind that listens: the next one
          // begins from nothing.
          for (const end of listeners) {
            end();
          }
          starting = null;
          set({ engine: { phase: "unavailable", message: messageOf(error) } });
        }
      })();
      return starting;
    },

    async updateSettings(patch) {
      try {
        const settings = await connection.call("settings.set", patch);
        set({ settings, settingsError: null });
      } catch (error) {
        set({ settingsError: messageOf(error) });
      }
    },
  }));
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

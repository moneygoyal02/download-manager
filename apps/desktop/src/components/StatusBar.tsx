import type { ResourceMode } from "@dlm/protocol";

import type { EngineStatus } from "../state/appStore";
import type { CountsStore } from "../state/countsStore";
import type { ProgressStore } from "../state/progressStore";
import { strings } from "../strings";
import { DownloadsSummary } from "./DownloadsSummary";

export interface StatusBarProps {
  engine: EngineStatus;
  /** The mode the engine is in, where it has said so. */
  mode: ResourceMode | undefined;
  counts: CountsStore;
  progress: ProgressStore;
}

/**
 * The name the status bar has in the document. The rate of a download stands in its row as
 * well, so a script that reads the page asks for what stands in here, and not for a text
 * wherever it stands.
 */
export const STATUS_BAR_ID = "status-bar";

/**
 * The line at the foot of the window: how many downloads are at work and how many wait, their
 * rate, the mode the engine is in, and whether the engine is there.
 *
 * Only the state of the engine is announced to a screen reader. The counts and the rate change
 * many times a minute, and are read by whoever goes to them (docs/architecture.md, section 8.4).
 */
export function StatusBar({ engine, mode, counts, progress }: StatusBarProps) {
  return (
    <footer
      id={STATUS_BAR_ID}
      className="flex items-center gap-3 border-t border-line px-3 py-1 text-xs text-content-muted"
    >
      <DownloadsSummary counts={counts} progress={progress} />
      {mode !== undefined && <span>{strings.status.mode(strings.diagnostics.modes[mode])}</span>}
      <span role="status" className="ml-auto">
        {describe(engine)}
      </span>
    </footer>
  );
}

function describe(engine: EngineStatus): string {
  switch (engine.phase) {
    case "connecting":
      return strings.status.connecting;
    case "connected":
      return strings.status.connected(engine.info.engine_version, engine.hello.protocol);
    case "unavailable":
      return strings.status.unavailable(engine.message);
  }
}

import { useState, type ReactNode } from "react";

import type { EngineStatus } from "../state/appStore";
import { strings } from "../strings";

export interface DiagnosticsPanelProps {
  engine: EngineStatus;
  interfaceVersion: string;
  /** Asks the shell to load the page again. Rejects with the reason when the shell cannot. */
  onReload: () => Promise<void>;
}

/**
 * Shows what the running engine reported about itself: every value is one the engine said, or a
 * sentence that stands for one. Nothing here is computed in the page.
 *
 * Below that, the way out for a page that shows something stale: to be loaded again. It is
 * offered whatever the engine said, and most of all when it said nothing.
 */
export function DiagnosticsPanel({ engine, interfaceVersion, onReload }: DiagnosticsPanelProps) {
  return (
    <section aria-labelledby="diagnostics-heading" className="max-w-3xl">
      <h2 id="diagnostics-heading" className="text-lg font-semibold">
        {strings.diagnostics.heading}
      </h2>
      <div className="mt-3">{renderBody(engine, interfaceVersion)}</div>
      <ReloadSection onReload={onReload} />
    </section>
  );
}

function ReloadSection({ onReload }: Pick<DiagnosticsPanelProps, "onReload">) {
  const [failure, setFailure] = useState<string | null>(null);

  return (
    <section
      aria-labelledby="diagnostics-reload-heading"
      className="mt-6 border-t border-line pt-4"
    >
      <h3 id="diagnostics-reload-heading" className="font-semibold">
        {strings.diagnostics.reloadHeading}
      </h3>
      <p className="mt-1 text-content-muted">{strings.diagnostics.reloadNote}</p>
      <button
        type="button"
        className="mt-3 rounded border border-line px-3 py-1"
        onClick={() => {
          setFailure(null);
          onReload().catch((error: unknown) => {
            setFailure(error instanceof Error ? error.message : String(error));
          });
        }}
      >
        {strings.diagnostics.reload}
      </button>
      {failure !== null && (
        <p role="alert" className="mt-2 text-danger">
          {strings.diagnostics.reloadFailed(failure)}
        </p>
      )}
    </section>
  );
}

function renderBody(engine: EngineStatus, interfaceVersion: string): ReactNode {
  if (engine.phase === "connecting") {
    return <p className="text-content-muted">{strings.diagnostics.waiting}</p>;
  }
  if (engine.phase === "unavailable") {
    return <p className="text-danger">{strings.diagnostics.unavailable(engine.message)}</p>;
  }

  const { hello, info } = engine;
  const capabilities =
    hello.capabilities.length > 0
      ? hello.capabilities.join(", ")
      : strings.diagnostics.noCapabilities;
  const rows: (readonly [string, string])[] = [
    [strings.diagnostics.engineVersion, info.engine_version],
    [strings.diagnostics.interfaceVersion, interfaceVersion],
    [strings.diagnostics.protocol, String(hello.protocol)],
    [strings.diagnostics.capabilities, capabilities],
    [
      strings.diagnostics.downloadEngine,
      hello.capabilities.includes("downloads")
        ? strings.diagnostics.downloadEnginePresent
        : strings.diagnostics.downloadEngineAbsent,
    ],
  ];
  // What an engine says only when it runs downloads is shown only when it was said.
  if (info.mode !== undefined) {
    rows.push([strings.diagnostics.mode, strings.diagnostics.modes[info.mode]]);
  }
  if (info.credentials_kept !== undefined) {
    rows.push([
      strings.diagnostics.credentials,
      info.credentials_kept
        ? strings.diagnostics.credentialsKept
        : strings.diagnostics.credentialsNotKept,
    ]);
  }
  rows.push(
    [strings.diagnostics.schemaVersion, String(info.schema_version)],
    [strings.diagnostics.dataFolder, info.paths.data_dir],
    [strings.diagnostics.logsFolder, info.paths.logs_dir],
    [strings.diagnostics.cacheFolder, info.paths.cache_dir],
    [strings.diagnostics.databaseFile, info.paths.database_file],
  );
  if (info.database_moved_aside !== undefined) {
    rows.push([strings.diagnostics.databaseMovedAside, info.database_moved_aside]);
  }

  return (
    <>
      <dl className="grid grid-cols-[14rem_1fr] gap-x-4 gap-y-1">
        {rows.map(([label, value]) => (
          <div key={label} className="contents">
            <dt className="text-content-muted">{label}</dt>
            <dd className="break-all">{value}</dd>
          </div>
        ))}
      </dl>
      {info.database_moved_aside !== undefined && (
        <p role="note" className="mt-4">
          {strings.diagnostics.databaseMovedAsideNote}
        </p>
      )}
      <p className="mt-4 text-content-muted">{strings.diagnostics.localOnly}</p>
    </>
  );
}

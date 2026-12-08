import type { ReactNode } from "react";

import type { EngineStatus } from "../state/appStore";
import { strings } from "../strings";

export interface DiagnosticsPanelProps {
  engine: EngineStatus;
  interfaceVersion: string;
}

/**
 * Shows what the running engine reported about itself: every value is one the engine said, or a
 * sentence that stands for one. Nothing here is computed in the page.
 */
export function DiagnosticsPanel({ engine, interfaceVersion }: DiagnosticsPanelProps) {
  return (
    <section aria-labelledby="diagnostics-heading" className="max-w-3xl">
      <h2 id="diagnostics-heading" className="text-lg font-semibold">
        {strings.diagnostics.heading}
      </h2>
      <div className="mt-3">{renderBody(engine, interfaceVersion)}</div>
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

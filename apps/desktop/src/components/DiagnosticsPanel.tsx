import type { ReactNode } from "react";

import type { EngineStatus } from "../state/appStore";
import { strings } from "../strings";

export interface DiagnosticsPanelProps {
  engine: EngineStatus;
  interfaceVersion: string;
}

/** Shows what the running engine reported about itself. Nothing here is computed in the page. */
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
  const rows: ReadonlyArray<readonly [string, string]> = [
    [strings.diagnostics.engineVersion, info.engine_version],
    [strings.diagnostics.interfaceVersion, interfaceVersion],
    [strings.diagnostics.protocol, String(hello.protocol)],
    [strings.diagnostics.capabilities, capabilities],
    [strings.diagnostics.schemaVersion, String(info.schema_version)],
    [strings.diagnostics.dataFolder, info.paths.data_dir],
    [strings.diagnostics.logsFolder, info.paths.logs_dir],
    [strings.diagnostics.cacheFolder, info.paths.cache_dir],
    [strings.diagnostics.databaseFile, info.paths.database_file],
  ];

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
      <p className="mt-4 text-content-muted">{strings.diagnostics.localOnly}</p>
    </>
  );
}

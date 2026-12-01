import { invoke } from "@tauri-apps/api/core";

import type { ProbeResult } from "../diagnostics/isolation";

/** The few things the interface asks of the desktop shell itself, as opposed to the engine. */
export interface ShellBridge {
  /** Tells the shell that the first real state is on screen. Used for start-up measurements. */
  frontendReady(): Promise<void>;

  /** What the shell was asked to do on its command line for diagnostics, if anything. */
  diagnostics(): Promise<ShellDiagnostics>;

  /** Hands the results of the isolation self-test back to the shell. */
  reportIsolation(results: ProbeResult[]): Promise<void>;
}

export interface ShellDiagnostics {
  /** Loopback port of the test harness's listener, when an isolation self-test was requested. */
  isolation_test_port: number | null;
}

export function createTauriShell(): ShellBridge {
  return {
    frontendReady: () => invoke("shell_frontend_ready"),
    diagnostics: () => invoke<ShellDiagnostics>("shell_diagnostics"),
    reportIsolation: (results) => invoke("shell_report_isolation", { results }),
  };
}

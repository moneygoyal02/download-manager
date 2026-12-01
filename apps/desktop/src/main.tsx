import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./App";
import { EngineConnection } from "./bridge/engine";
import { createTauriShell, type ShellBridge } from "./bridge/shell";
import { createTauriTransport } from "./bridge/tauriTransport";
import { runIsolationProbes } from "./diagnostics/isolation";
import { createAppStore } from "./state/appStore";
import "./styles.css";

const shell = createTauriShell();
const connection = new EngineConnection(createTauriTransport(), {
  name: "dlm-desktop-ui",
  version: __APP_VERSION__,
});
const store = createAppStore(connection);

const container = document.getElementById("root");
if (container === null) {
  throw new Error("The page has no root element.");
}
createRoot(container).render(
  <StrictMode>
    <App store={store} shell={shell} interfaceVersion={__APP_VERSION__} />
  </StrictMode>,
);

void runIsolationSelfTestIfRequested(shell);

/** Runs only when the test harness started the application with a listener port to probe. */
async function runIsolationSelfTestIfRequested(bridge: ShellBridge): Promise<void> {
  try {
    const { isolation_test_port: port } = await bridge.diagnostics();
    if (port === null) {
      return;
    }
    // Let the interface connect and render first, so the test runs against the page as it is used.
    await store.getState().start();
    const results = await runIsolationProbes(port);
    await bridge.reportIsolation(results);
  } catch {
    // Without a report the harness fails the test, which is the correct result.
  }
}

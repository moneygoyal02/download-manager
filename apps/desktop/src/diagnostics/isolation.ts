// Isolation self-test.
//
// The page must not be able to contact anything except the local bridge. This module proves it from
// inside the real WebView: it tries every way a page can make a request, against a listener that
// the test harness opened on the loopback interface. Every attempt must fail, and the listener must
// see no connection at all.
//
// This is the one file in the interface that is allowed to name network APIs; the lint rule that
// forbids them everywhere else is switched off here and nowhere else.

export interface ProbeResult {
  probe: string;
  /** `refused`: stopped before a request left. `succeeded`: the request got through. */
  outcome: "refused" | "succeeded" | "no-signal";
  /** The policy directive that stopped it, when the browser reported one. */
  directive: string | null;
  detail: string;
}

type Attempt = (
  httpUrl: string,
  socketUrl: string,
) => Promise<"refused" | "succeeded" | "no-signal">;

const SETTLE_MILLISECONDS = 400;
const TIMEOUT_MILLISECONDS = 2500;

export async function runIsolationProbes(port: number): Promise<ProbeResult[]> {
  const violations: SecurityPolicyViolationEvent[] = [];
  const record = (event: SecurityPolicyViolationEvent) => violations.push(event);
  document.addEventListener("securitypolicyviolation", record);

  const results: ProbeResult[] = [];
  try {
    for (const [probe, attempt] of PROBES) {
      const seenBefore = violations.length;
      const httpUrl = `http://127.0.0.1:${port}/isolation-probe/${probe}`;
      const socketUrl = `ws://127.0.0.1:${port}/isolation-probe/${probe}`;

      let outcome: ProbeResult["outcome"];
      let detail = "";
      try {
        outcome = await withTimeout(attempt(httpUrl, socketUrl));
      } catch (error) {
        outcome = "refused";
        detail = error instanceof Error ? `${error.name}: ${error.message}` : String(error);
      }
      await pause(SETTLE_MILLISECONDS);

      const reported = violations
        .slice(seenBefore)
        .find((event) => event.blockedURI.includes(`:${port}`));
      if (reported !== undefined && outcome !== "succeeded") {
        outcome = "refused";
      }
      results.push({ probe, outcome, directive: reported?.effectiveDirective ?? null, detail });
    }
  } finally {
    document.removeEventListener("securitypolicyviolation", record);
  }
  return results;
}

const PROBES: ReadonlyArray<readonly [string, Attempt]> = [
  [
    "fetch",
    async (url) => {
      await fetch(url, { mode: "no-cors", cache: "no-store" });
      return "succeeded";
    },
  ],
  [
    "xhr",
    (url) =>
      new Promise((resolve) => {
        const request = new XMLHttpRequest();
        request.onload = () => resolve("succeeded");
        request.onerror = () => resolve("refused");
        request.open("GET", url);
        request.send();
      }),
  ],
  [
    "websocket",
    (_url, socketUrl) =>
      new Promise((resolve) => {
        const socket = new WebSocket(socketUrl);
        socket.onopen = () => {
          socket.close();
          resolve("succeeded");
        };
        socket.onerror = () => resolve("refused");
      }),
  ],
  [
    "eventsource",
    (url) =>
      new Promise((resolve) => {
        const source = new EventSource(url);
        source.onopen = () => {
          source.close();
          resolve("succeeded");
        };
        source.onerror = () => {
          source.close();
          resolve("refused");
        };
      }),
  ],
  [
    "beacon",
    async (url) => {
      // The return value only says whether the browser queued it; the listener and the policy
      // event decide the outcome.
      navigator.sendBeacon(url, "probe");
      return "no-signal";
    },
  ],
  [
    "image",
    (url) =>
      new Promise((resolve) => {
        const image = new Image();
        image.onload = () => resolve("succeeded");
        image.onerror = () => resolve("refused");
        image.src = url;
      }),
  ],
  [
    "script",
    (url) =>
      new Promise((resolve) => {
        const script = document.createElement("script");
        script.onload = () => resolve("succeeded");
        script.onerror = () => resolve("refused");
        script.src = url;
        document.head.append(script);
        script.remove();
      }),
  ],
  [
    "frame",
    async (url) => {
      const frame = document.createElement("iframe");
      frame.hidden = true;
      frame.src = url;
      document.body.append(frame);
      await pause(SETTLE_MILLISECONDS);
      frame.remove();
      return "no-signal";
    },
  ],
  [
    "popup",
    async (url) => {
      const opened = window.open(url, "_blank", "noopener");
      opened?.close();
      return "no-signal";
    },
  ],
  [
    "form",
    async (url) => {
      const form = document.createElement("form");
      form.method = "post";
      form.action = url;
      form.hidden = true;
      document.body.append(form);
      form.submit();
      await pause(SETTLE_MILLISECONDS);
      form.remove();
      return "no-signal";
    },
  ],
  [
    // Last, because an allowed navigation would replace this page; the harness would then see the
    // connection and never receive a report, and fail the test either way.
    "navigation",
    async (url) => {
      window.location.assign(url);
      await pause(SETTLE_MILLISECONDS);
      return "no-signal";
    },
  ],
];

function pause(milliseconds: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

function withTimeout<T>(attempt: Promise<T>): Promise<T | "no-signal"> {
  return Promise.race([attempt, pause(TIMEOUT_MILLISECONDS).then(() => "no-signal" as const)]);
}

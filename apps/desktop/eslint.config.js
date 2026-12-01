import jsxA11y from "eslint-plugin-jsx-a11y";
import reactHooks from "eslint-plugin-react-hooks";
import tseslint from "typescript-eslint";

// The interface talks to the engine through the local bridge and to nothing else. These rules stop
// network code from being written at all; the content-security policy stops it at runtime
// (docs/architecture.md, section 18.3, layer 1).
const reason = "The interface must not use network APIs. Go through src/bridge instead.";
const networkGlobals = [
  "fetch",
  "XMLHttpRequest",
  "WebSocket",
  "EventSource",
  "WebTransport",
  "RTCPeerConnection",
];
const networkProperties = [
  ...networkGlobals.flatMap((name) => [
    { object: "window", property: name, message: reason },
    { object: "globalThis", property: name, message: reason },
    { object: "self", property: name, message: reason },
  ]),
  { object: "navigator", property: "sendBeacon", message: reason },
];

export default tseslint.config(
  { ignores: ["dist/**", "src-tauri/**"] },
  ...tseslint.configs.strict,
  {
    files: ["src/**/*.{ts,tsx}"],
    ...jsxA11y.flatConfigs.recommended,
  },
  {
    files: ["src/**/*.{ts,tsx}"],
    plugins: { "react-hooks": reactHooks },
    rules: {
      "react-hooks/rules-of-hooks": "error",
      "react-hooks/exhaustive-deps": "error",
      "no-restricted-globals": [
        "error",
        ...networkGlobals.map((name) => ({ name, message: reason })),
      ],
      "no-restricted-properties": ["error", ...networkProperties],
    },
  },
  {
    // The single exception: the self-test that proves these APIs are blocked has to call them.
    files: ["src/diagnostics/isolation.ts"],
    rules: {
      "no-restricted-globals": "off",
      "no-restricted-properties": "off",
    },
  },
);

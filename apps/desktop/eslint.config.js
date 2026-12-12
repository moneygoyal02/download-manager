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

// What the interface shows comes from servers: names of files, types, addresses, the text of an
// error. All of it is shown as text. These rules stop the ways in which a component could hand
// a text to the document as markup (docs/phase-5b-plan.md, section 8, check 7).
const markup = "Text is shown as text. No component hands the document markup.";
const markupSyntax = [
  { selector: "JSXAttribute[name.name='dangerouslySetInnerHTML']", message: markup },
  { selector: "Property[key.name='dangerouslySetInnerHTML']", message: markup },
  {
    selector: "AssignmentExpression[left.property.name=/^(innerHTML|outerHTML|srcdoc)$/]",
    message: markup,
  },
  {
    selector:
      "CallExpression[callee.property.name=/^(insertAdjacentHTML|setHTMLUnsafe|createContextualFragment|parseFromString)$/]",
    message: markup,
  },
  {
    selector: "CallExpression[callee.object.name='document'][callee.property.name=/^write(ln)?$/]",
    message: markup,
  },
];

// The page writes to the clipboard in one place, when the user asks for the address of a
// download, and reads it nowhere: what a user pastes into a field, the document hands to that
// field (docs/phase-5b-plan.md, section 4.4).
const clipboard =
  "The clipboard is written through src/bridge/clipboard.ts, on the user's word, and read nowhere.";
const clipboardSyntax = [
  { selector: "MemberExpression[property.name='clipboard']", message: clipboard },
  { selector: "MemberExpression[property.name='clipboardData']", message: clipboard },
  { selector: "CallExpression[callee.property.name='execCommand']", message: clipboard },
];
// What holds in that one place too: it writes a text, and nothing else.
const clipboardReading = [
  { selector: "MemberExpression[property.name=/^(read|readText|write)$/]", message: clipboard },
  { selector: "MemberExpression[property.name='clipboardData']", message: clipboard },
  { selector: "CallExpression[callee.property.name='execCommand']", message: clipboard },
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
      "no-restricted-syntax": ["error", ...markupSyntax, ...clipboardSyntax],
    },
  },
  {
    // The one place that names the clipboard of the document, and only to write a text to it.
    files: ["src/bridge/clipboard.ts"],
    rules: {
      "no-restricted-syntax": ["error", ...markupSyntax, ...clipboardReading],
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

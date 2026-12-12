import type { Visibility } from "../state/visibility";

/** What this file reads of a document. A test hands in something smaller than a document. */
export interface VisiblePage {
  readonly visibilityState: DocumentVisibilityState;
  addEventListener(type: "visibilitychange", listener: () => void): void;
  removeEventListener(type: "visibilitychange", listener: () => void): void;
}

/**
 * The visibility the document reports: the page is hidden when its window is minimised, and
 * visible again when the window is back. The document knows only what its WebView is told. On
 * Windows the WebView does not hear of a minimised window by itself, and the shell tells it
 * (docs/architecture.md, section 8.3); the end-to-end script holds on the built program that a
 * minimised window is handed nothing.
 */
export function createPageVisibility(page: VisiblePage = document): Visibility {
  const visible = () => page.visibilityState === "visible";
  return {
    isVisible: visible,
    onChange(listener) {
      const told = () => {
        listener(visible());
      };
      page.addEventListener("visibilitychange", told);
      return () => {
        page.removeEventListener("visibilitychange", told);
      };
    },
  };
}

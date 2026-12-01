import type { Theme } from "@dlm/protocol";
import { useEffect } from "react";

export type AppliedTheme = "light" | "dark";

const DARK_QUERY = "(prefers-color-scheme: dark)";

export function resolveTheme(setting: Theme, systemPrefersDark: boolean): AppliedTheme {
  if (setting === "system") {
    return systemPrefersDark ? "dark" : "light";
  }
  return setting;
}

/**
 * Applies the theme to the document, and follows the operating system while the setting says so.
 * The listener exists only while the setting is "system".
 */
export function useAppliedTheme(setting: Theme): void {
  useEffect(() => {
    const root = document.documentElement;
    const system = typeof window.matchMedia === "function" ? window.matchMedia(DARK_QUERY) : null;
    const apply = () => {
      root.dataset.theme = resolveTheme(setting, system?.matches ?? false);
    };

    apply();
    if (setting !== "system" || system === null) {
      return undefined;
    }
    system.addEventListener("change", apply);
    return () => {
      system.removeEventListener("change", apply);
    };
  }, [setting]);
}

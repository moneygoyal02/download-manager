import type { CloseButton, Settings, SettingsPatch, Theme } from "@dlm/protocol";
import { useEffect, useId, useRef } from "react";

import { strings } from "../strings";

const THEMES: readonly Theme[] = ["system", "light", "dark"];
const CLOSE_BUTTONS: readonly CloseButton[] = ["tray", "quit"];

export interface SettingsDialogProps {
  open: boolean;
  settings: Settings | null;
  error: string | null;
  onChange(patch: SettingsPatch): void;
  onClose(): void;
}

/**
 * The settings dialog. It offers only settings that already have an effect; each change is sent to
 * the engine at once, and the controls show what the engine confirmed.
 */
export function SettingsDialog({ open, settings, error, onChange, onClose }: SettingsDialogProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  const titleId = useId();

  useEffect(() => {
    const element = dialog.current;
    if (element === null) {
      return;
    }
    if (open && !element.open) {
      element.showModal();
    } else if (!open && element.open) {
      element.close();
    }
  }, [open]);

  return (
    <dialog
      ref={dialog}
      aria-labelledby={titleId}
      onClose={onClose}
      className="m-auto w-[28rem] max-w-[90vw] rounded border border-line bg-surface p-5 text-content"
    >
      <h2 id={titleId} className="text-lg font-semibold">
        {strings.settings.title}
      </h2>

      {settings === null ? (
        <p className="mt-4 text-content-muted">{strings.settings.loading}</p>
      ) : (
        <section aria-label={strings.settings.general} className="mt-4 flex flex-col gap-4">
          <h3 className="font-semibold">{strings.settings.general}</h3>

          <fieldset>
            <legend className="mb-1 text-content-muted">{strings.settings.theme}</legend>
            {THEMES.map((theme) => (
              <label key={theme} className="flex items-center gap-2 py-0.5">
                <input
                  type="radio"
                  name="theme"
                  value={theme}
                  checked={settings.general.theme === theme}
                  onChange={() => {
                    onChange({ general: { theme } });
                  }}
                />
                {strings.settings.themeOptions[theme]}
              </label>
            ))}
          </fieldset>

          <fieldset>
            <legend className="mb-1 text-content-muted">{strings.settings.closeButton}</legend>
            {CLOSE_BUTTONS.map((closeButton) => (
              <label key={closeButton} className="flex items-center gap-2 py-0.5">
                <input
                  type="radio"
                  name="close-button"
                  value={closeButton}
                  checked={settings.general.close_button === closeButton}
                  onChange={() => {
                    onChange({ general: { close_button: closeButton } });
                  }}
                />
                {strings.settings.closeButtonOptions[closeButton]}
              </label>
            ))}
          </fieldset>
        </section>
      )}

      {error !== null && (
        <p role="alert" className="mt-4 text-danger">
          {strings.settings.saveFailed(error)}
        </p>
      )}

      <div className="mt-5 flex justify-end">
        <button
          type="button"
          className="rounded border border-line px-3 py-1"
          onClick={() => dialog.current?.close()}
        >
          {strings.settings.close}
        </button>
      </div>
    </dialog>
  );
}

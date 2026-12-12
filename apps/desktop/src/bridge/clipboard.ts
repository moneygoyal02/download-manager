/** The clipboard of the system, as far as the page uses it: it writes, and never reads. */
export interface Clipboard {
  /** Puts a text on the clipboard. Rejects where the window is not let to, with the reason. */
  write(text: string): Promise<void>;
}

/**
 * The clipboard as the document offers it. The page writes to it when the user asks for the
 * address of a download to be copied, and on no other occasion; it reads it only in a paste the
 * user makes, which the document hands to the field that is pasted into
 * (docs/phase-5b-plan.md, section 4.4).
 */
export function createClipboard(): Clipboard {
  return {
    async write(text: string): Promise<void> {
      // A document that is not served in a way the WebView trusts has no clipboard at all.
      const clipboard = navigator.clipboard as typeof navigator.clipboard | undefined;
      if (clipboard === undefined) {
        throw new Error("This window has no way to the clipboard.");
      }
      await clipboard.writeText(text);
    },
  };
}

import { afterEach, describe, expect, it, vi } from "vitest";

import { createClipboard } from "./clipboard";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("the clipboard of the page", () => {
  it("writes a text through what the document offers for it, and nothing else", async () => {
    const writeText = vi.fn(() => Promise.resolve());
    const readText = vi.fn();
    vi.stubGlobal("navigator", { clipboard: { writeText, readText } });

    await createClipboard().write("an address");

    expect(writeText).toHaveBeenCalledExactlyOnceWith("an address");
    expect(readText).not.toHaveBeenCalled();
  });

  it("says so where the window has no way to the clipboard", async () => {
    vi.stubGlobal("navigator", {});

    await expect(createClipboard().write("an address")).rejects.toThrow(
      "This window has no way to the clipboard.",
    );
  });

  it("passes on why the WebView did not take the text", async () => {
    vi.stubGlobal("navigator", {
      clipboard: { writeText: () => Promise.reject(new Error("Document is not focused.")) },
    });

    await expect(createClipboard().write("an address")).rejects.toThrow("Document is not focused.");
  });
});

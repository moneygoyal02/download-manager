import { waitFor } from "@testing-library/react";
import { expect } from "vitest";

import type { Clipboard } from "../bridge/clipboard";
import { EngineConnection } from "../bridge/engine";
import { DownloadsData } from "../state/downloadsData";
import { ManualVisibility } from "../state/visibility";
import { FakeEngine } from "./fakeEngine";

/** What a component test of the list stands on: an engine, and the page's data about it. */
export interface PageData {
  engine: FakeEngine;
  connection: EngineConnection;
  visibility: ManualVisibility;
  downloads: DownloadsData;
}

/** The page's data on an engine, not started: nothing has been asked of the engine yet. */
export function pageData(engine = new FakeEngine()): PageData {
  const connection = new EngineConnection(engine, { name: "test", version: "1" });
  const visibility = new ManualVisibility(true);
  const downloads = new DownloadsData(connection, visibility);
  return { engine, connection, visibility, downloads };
}

/** Waits until the page has read the downloads: from there on it asks for nothing by itself. */
export async function untilRead(downloads: DownloadsData): Promise<void> {
  await waitFor(() => {
    expect(downloads.counts.state.getState().counts).not.toBeNull();
    expect(downloads.list.window.getState().phase).toBe("ready");
    expect(downloads.counts.isBusy() || downloads.list.isBusy()).toBe(false);
  });
}

/** The page's data on an engine, started, with the list and the counts read once. */
export async function startedPageData(engine = new FakeEngine()): Promise<PageData> {
  const data = pageData(engine);
  await data.downloads.start();
  await untilRead(data.downloads);
  return data;
}

/** A clipboard of a test: what was written to it, and a way to have it refuse. */
export class FakeClipboard implements Clipboard {
  /** Every text that was written, in order. */
  readonly written: string[] = [];
  /** Why the next writes are refused, as a WebView refuses them. `null`: they are taken. */
  refuses: string | null = null;

  write(text: string): Promise<void> {
    if (this.refuses !== null) {
      return Promise.reject(new Error(this.refuses));
    }
    this.written.push(text);
    return Promise.resolve();
  }
}

import type { DownloadSummary } from "@dlm/protocol";
import { describe, expect, it } from "vitest";

import { isSelected, MOST_SELECTED, SelectionStore, targetsOf } from "./selectionStore";

function row(id: number, given: Partial<DownloadSummary> = {}): DownloadSummary {
  return {
    id,
    url: `address-${String(id)}`,
    folder: "D:/Downloads",
    state: "paused",
    downloaded_size: 0,
    priority: "normal",
    range_support: "unknown",
    integrity: "pending",
    added_at: 1_796_124_000_000 + id,
    ...given,
  };
}

function selectedIds(store: SelectionStore): number[] {
  return [...store.state.getState().rows.keys()];
}

describe("the selection of the list", () => {
  it("holds nothing at first, and a command is for nothing", () => {
    const store = new SelectionStore();
    expect(targetsOf(store.state.getState())).toEqual({ kind: "none" });
    expect(isSelected(store.state.getState(), 1)).toBe(false);
  });

  it("selects one download and no other, by its number", () => {
    const store = new SelectionStore();
    store.only(row(1));
    store.only(row(2));

    expect(selectedIds(store)).toEqual([2]);
    expect(isSelected(store.state.getState(), 2)).toBe(true);
    expect(isSelected(store.state.getState(), 1)).toBe(false);
    expect(targetsOf(store.state.getState())).toEqual({
      kind: "some",
      rows: [row(2)],
      byTheKeys: false,
    });
  });

  it("selects a download that is not selected and takes out one that is", () => {
    const store = new SelectionStore();
    expect(store.toggle(row(1))).toBe(true);
    expect(store.toggle(row(2))).toBe(true);
    expect(selectedIds(store)).toEqual([1, 2]);
    expect(store.toggle(row(1))).toBe(true);
    expect(selectedIds(store)).toEqual([2]);
  });

  it("selects several at once in the place of what was selected, and no more than one request names", () => {
    const store = new SelectionStore();
    store.only(row(9));
    expect(store.these([row(1), row(2), row(3)])).toBe(true);
    expect(selectedIds(store)).toEqual([1, 2, 3]);

    const tooMany = Array.from({ length: MOST_SELECTED + 1 }, (_, index) => row(index + 1));
    expect(store.these(tooMany)).toBe(false);
    expect(selectedIds(store)).toEqual([1, 2, 3]);

    expect(store.these(tooMany.slice(0, MOST_SELECTED))).toBe(true);
    expect(store.state.getState().rows.size).toBe(MOST_SELECTED);
    // One by one no further download is selected either.
    expect(store.toggle(row(MOST_SELECTED + 1))).toBe(false);
    expect(store.state.getState().rows.size).toBe(MOST_SELECTED);
    // One that is selected is still taken out.
    expect(store.toggle(row(1))).toBe(true);
    expect(store.state.getState().rows.size).toBe(MOST_SELECTED - 1);
  });

  it("selects everything the list holds without a number for each", () => {
    const store = new SelectionStore();
    store.only(row(1));
    store.everything();

    const selection = store.state.getState();
    expect(selection.everything).toBe(true);
    expect(selection.rows.size).toBe(0);
    // Also a download the page has never read.
    expect(isSelected(selection, 123_456)).toBe(true);
    expect(targetsOf(selection)).toEqual({ kind: "everything" });
    // Everything has no numbers to take one out of.
    expect(store.toggle(row(5))).toBe(false);
    expect(store.state.getState().everything).toBe(true);

    store.only(row(5));
    expect(store.state.getState().everything).toBe(false);
    expect(selectedIds(store)).toEqual([5]);
  });

  it("selects nothing when it is cleared, and leaves the keys where they are", () => {
    const store = new SelectionStore();
    store.setCursor(row(7));
    store.these([row(1), row(2)]);
    store.clear();
    expect(selectedIds(store)).toEqual([]);
    expect(store.state.getState().cursor).toEqual(row(7));

    store.everything();
    store.clear();
    expect(store.state.getState().everything).toBe(false);
  });

  it("has a command be for the download the keys are on where nothing is selected", () => {
    const store = new SelectionStore();
    store.setCursor(row(7));
    expect(targetsOf(store.state.getState())).toEqual({
      kind: "some",
      rows: [row(7)],
      byTheKeys: true,
    });

    // A selection goes before the keys.
    store.only(row(1));
    expect(targetsOf(store.state.getState())).toEqual({
      kind: "some",
      rows: [row(1)],
      byTheKeys: false,
    });
  });

  it("keeps the row of a selected download as the engine last told it, and says when its state changed", () => {
    const store = new SelectionStore();
    store.only(row(1, { state: "paused" }));

    // A change that is no change of state.
    expect(store.updated(row(1, { state: "paused", downloaded_size: 10 }))).toBeNull();
    expect(store.state.getState().rows.get(1)?.downloaded_size).toBe(10);

    expect(store.updated(row(1, { state: "queued", downloaded_size: 10 }))).toBe("paused");
    expect(store.state.getState().rows.get(1)?.state).toBe("queued");
  });

  it("does the same for the download the keys are on, and says nothing of any other", () => {
    const store = new SelectionStore();
    store.setCursor(row(3, { state: "downloading" }));

    expect(store.updated(row(3, { state: "completed" }))).toBe("downloading");
    expect(store.state.getState().cursor?.state).toBe("completed");
    expect(store.updated(row(4, { state: "completed" }))).toBeNull();
    expect(store.state.getState().rows.size).toBe(0);
  });

  it("follows no download one by one while everything is selected, but the one the keys are on", () => {
    const store = new SelectionStore();
    store.setCursor(row(3, { state: "downloading" }));
    store.everything();

    expect(store.updated(row(8, { state: "failed" }))).toBeNull();
    expect(store.updated(row(3, { state: "failed" }))).toBe("downloading");
  });

  it("lets go of a download that was taken off the record", () => {
    const store = new SelectionStore();
    store.these([row(1), row(2)]);
    store.setCursor(row(2));

    store.removed(2);

    expect(selectedIds(store)).toEqual([1]);
    expect(store.state.getState().cursor).toBeNull();
    // A download nobody had selected changes nothing, and tells nobody.
    const before = store.state.getState();
    store.removed(99);
    expect(store.state.getState()).toBe(before);
  });

  it("takes what the list has read of a selected download, and keeps what the list does not hold", () => {
    const store = new SelectionStore();
    store.these([row(1, { state: "paused" }), row(2, { state: "paused" })]);
    store.setCursor(row(1, { state: "paused" }));
    const read = new Map([[1, row(1, { state: "stopped" })]]);

    store.refreshed((id) => read.get(id));

    expect(store.state.getState().rows.get(1)?.state).toBe("stopped");
    expect(store.state.getState().rows.get(2)?.state).toBe("paused");
    expect(store.state.getState().cursor?.state).toBe("stopped");

    // Read again with nothing new: nobody is told.
    const before = store.state.getState();
    store.refreshed((id) => (id === 1 ? before.rows.get(1) : undefined));
    expect(store.state.getState()).toBe(before);
  });
});

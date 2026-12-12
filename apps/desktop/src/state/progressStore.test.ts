import { describe, expect, it, vi } from "vitest";

import { NUMBERS_KEPT, ProgressStore } from "./progressStore";

describe("the store of the numbers at work", () => {
  it("holds no numbers and no total before a message has arrived", () => {
    const progress = new ProgressStore();

    expect(progress.numbers.size).toBe(0);
    expect(progress.totals.getState().last).toBeNull();
  });

  it("takes the three numbers of each download a message names, as the engine sent them", () => {
    const progress = new ProgressStore();

    progress.message({
      t: 1_796_124_537_000,
      rows: [
        [17, 104_857_600, 5_242_880, 4],
        [18, 2_097_152, 0, 1],
      ],
    });

    expect(progress.numbers.get(17)).toEqual({
      bytesDone: 104_857_600,
      bytesPerSecond: 5_242_880,
      connections: 4,
    });
    expect(progress.numbers.get(18)).toEqual({
      bytesDone: 2_097_152,
      bytesPerSecond: 0,
      connections: 1,
    });
    expect(progress.numbers.get(19)).toBeUndefined();
  });

  it("tells whoever shows a download of that download, and of no other", () => {
    const progress = new ProgressStore();
    const ofSeventeen = vi.fn();
    const ofEighteen = vi.fn();
    progress.numbers.subscribe(17, ofSeventeen);
    progress.numbers.subscribe(18, ofEighteen);

    progress.message({ t: 1, rows: [[17, 1024, 512, 1]] });
    progress.message({ t: 2, rows: [[17, 2048, 512, 1]] });

    expect(ofSeventeen).toHaveBeenCalledTimes(2);
    expect(ofEighteen).not.toHaveBeenCalled();
  });

  it("adds up the rates of the downloads the last message named, and of no message before it", () => {
    const progress = new ProgressStore();

    progress.message({
      t: 10,
      rows: [
        [1, 100, 3000, 2],
        [2, 100, 2000, 1],
      ],
    });
    expect(progress.totals.getState().last).toEqual({ at: 10, downloads: 2, bytesPerSecond: 5000 });

    // The second download was not named: its numbers did not change, and it adds nothing.
    progress.message({ t: 20, rows: [[1, 200, 3500, 2]] });
    expect(progress.totals.getState().last).toEqual({ at: 20, downloads: 1, bytesPerSecond: 3500 });
    expect(progress.numbers.get(2)?.bytesPerSecond).toBe(2000);
  });

  it("keeps the numbers of the downloads that were named last, and of no more than it says", () => {
    const progress = new ProgressStore();

    for (let id = 1; id <= NUMBERS_KEPT + 10; id += 1) {
      progress.message({ t: id, rows: [[id, 1, 1, 1]] });
      // The first download is at work all the while, and named with each message.
      progress.message({ t: id, rows: [[1, id, 1, 1]] });
    }

    expect(progress.numbers.size).toBe(NUMBERS_KEPT);
    expect(progress.numbers.has(1)).toBe(true);
    expect(progress.numbers.has(2)).toBe(false);
    expect(progress.numbers.has(NUMBERS_KEPT + 10)).toBe(true);
  });

  it("forgets everything at once, and tells whoever showed a number", () => {
    const progress = new ProgressStore();
    progress.message({ t: 1, rows: [[17, 1024, 512, 1]] });
    const ofSeventeen = vi.fn();
    const ofTotals = vi.fn();
    progress.numbers.subscribe(17, ofSeventeen);
    progress.totals.subscribe(ofTotals);

    progress.clear();
    progress.clear();

    expect(progress.numbers.size).toBe(0);
    expect(progress.totals.getState().last).toBeNull();
    expect(ofSeventeen).toHaveBeenCalledTimes(1);
    expect(ofTotals).toHaveBeenCalledTimes(1);
  });
});

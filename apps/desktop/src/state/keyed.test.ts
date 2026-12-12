import { describe, expect, it, vi } from "vitest";

import { Keyed } from "./keyed";

describe("Keyed", () => {
  it("holds values by their key and tells the listeners of the key that was set, and no others", () => {
    const rows = new Keyed<number, string>();
    const ofSeven = vi.fn();
    const ofEight = vi.fn();
    rows.subscribe(7, ofSeven);
    rows.subscribe(8, ofEight);

    rows.set(7, "first");
    rows.set(7, "second");

    expect(rows.get(7)).toBe("second");
    expect(rows.has(8)).toBe(false);
    expect(rows.size).toBe(1);
    expect(ofSeven).toHaveBeenCalledTimes(2);
    expect(ofEight).not.toHaveBeenCalled();
  });

  it("tells the listeners of a key that is taken away, once", () => {
    const rows = new Keyed<number, string>();
    const listener = vi.fn();
    rows.set(7, "value");
    rows.subscribe(7, listener);

    expect(rows.delete(7)).toBe(true);
    expect(rows.delete(7)).toBe(false);

    expect(rows.get(7)).toBeUndefined();
    expect(listener).toHaveBeenCalledTimes(1);
  });

  it("stops telling a listener that was removed, and keeps nothing for a key nobody listens for", () => {
    const rows = new Keyed<number, string>();
    const listener = vi.fn();
    const remove = rows.subscribe(7, listener);
    expect(rows.listenedKeys()).toBe(1);

    remove();
    rows.set(7, "value");

    expect(listener).not.toHaveBeenCalled();
    expect(rows.listenedKeys()).toBe(0);
  });

  it("replaces everything, and tells only the keys whose value is another one or is gone", () => {
    const rows = new Keyed<number, { name: string }>();
    const same = { name: "same" };
    rows.set(1, same);
    rows.set(2, { name: "changes" });
    rows.set(3, { name: "goes" });
    const told = { 1: vi.fn(), 2: vi.fn(), 3: vi.fn(), 4: vi.fn() };
    for (const key of [1, 2, 3, 4] as const) {
      rows.subscribe(key, told[key]);
    }

    rows.replace(
      [
        [1, { name: "same" }],
        [2, { name: "changed" }],
        [4, { name: "new" }],
      ],
      (before, after) => before.name === after.name,
    );

    // A value that says the same stays the value it was, so whoever shows it shows it unchanged.
    expect(rows.get(1)).toBe(same);
    expect(rows.get(2)).toEqual({ name: "changed" });
    expect(rows.has(3)).toBe(false);
    expect(rows.get(4)).toEqual({ name: "new" });
    expect(told[1]).not.toHaveBeenCalled();
    expect(told[2]).toHaveBeenCalledTimes(1);
    expect(told[3]).toHaveBeenCalledTimes(1);
    expect(told[4]).toHaveBeenCalledTimes(1);
    expect([...rows.keys()]).toEqual([1, 2, 4]);
  });

  it("takes everything away at once, and tells each key that was held", () => {
    const rows = new Keyed<number, string>();
    rows.set(1, "one");
    rows.set(2, "two");
    const ofOne = vi.fn();
    const ofThree = vi.fn();
    rows.subscribe(1, ofOne);
    rows.subscribe(3, ofThree);

    rows.clear();

    expect(rows.size).toBe(0);
    expect(ofOne).toHaveBeenCalledTimes(1);
    expect(ofThree).not.toHaveBeenCalled();
  });

  it("knows which key was set longest ago, a key that is set again being the newest", () => {
    const rows = new Keyed<number, string>();
    expect(rows.oldestKey()).toBeUndefined();
    rows.set(1, "one");
    rows.set(2, "two");
    rows.set(3, "three");

    rows.set(1, "one again");

    expect(rows.oldestKey()).toBe(2);
    expect([...rows.keys()]).toEqual([2, 3, 1]);
  });

  it("lets a listener remove itself, or another, while the listeners are told", () => {
    const rows = new Keyed<number, string>();
    const second = vi.fn();
    const removeFirst = rows.subscribe(7, () => {
      removeFirst();
      removeSecond();
    });
    const removeSecond = rows.subscribe(7, second);

    rows.set(7, "value");
    rows.set(7, "again");

    // Whoever was listening when the value was set is told of it; nobody is told afterwards.
    expect(second).toHaveBeenCalledTimes(1);
    expect(rows.listenedKeys()).toBe(0);
  });
});

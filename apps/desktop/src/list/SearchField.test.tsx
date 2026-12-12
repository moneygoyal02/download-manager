import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { EngineConnection } from "../bridge/engine";
import { ListStore } from "../state/listStore";
import { FakeEngine } from "../test/fakeEngine";
import { SEARCH_MOST_CHARACTERS, SEARCH_PAUSE_MS, SearchField } from "./SearchField";

function setup() {
  const engine = new FakeEngine();
  const connection = new EngineConnection(engine, { name: "test", version: "1" });
  const list = new ListStore(connection, () => true);
  render(<SearchField list={list} />);
  const field = screen.getByRole<HTMLInputElement>("searchbox", { name: "Search the downloads" });
  /** The text of every list the engine was asked for; `undefined` where none was named. */
  const asked = () =>
    engine.requests
      .filter((request) => request.method === "downloads.list")
      .map((request) => (request.params as { text?: string }).text);
  return { list, field, asked };
}

function type(field: HTMLElement, value: string): void {
  fireEvent.change(field, { target: { value } });
}

async function pass(milliseconds: number): Promise<void> {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(milliseconds);
  });
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("the search of the list", () => {
  it("asks the engine when the typing has paused for a third of a second, and once", async () => {
    const { field, asked } = setup();

    type(field, "u");
    await pass(100);
    type(field, "ub");
    await pass(100);
    type(field, "ubu");
    await pass(SEARCH_PAUSE_MS - 1);
    expect(asked()).toEqual([]);

    await pass(1);
    expect(asked()).toEqual(["ubu"]);
    // And no second time for the same text.
    await pass(5000);
    expect(asked()).toEqual(["ubu"]);
  });

  it("asks at once when Enter is pressed, and not again when the pause is over", async () => {
    const { field, asked } = setup();

    type(field, "iso");
    fireEvent.keyDown(field, { key: "Enter" });
    await pass(0);
    expect(asked()).toEqual(["iso"]);

    await pass(5000);
    expect(asked()).toEqual(["iso"]);
  });

  it("asks for every download again when the field is emptied", async () => {
    const { field, asked, list } = setup();
    type(field, "iso");
    await pass(SEARCH_PAUSE_MS);

    type(field, "");
    await pass(SEARCH_PAUSE_MS);

    // A list without a text is asked for by naming none.
    expect(asked()).toEqual(["iso", undefined]);
    expect(list.window.getState().query.text).toBe("");
  });

  it("has no timer while nothing was typed that the engine has not been asked for", async () => {
    const { field } = setup();
    expect(vi.getTimerCount()).toBe(0);

    type(field, "iso");
    expect(vi.getTimerCount()).toBe(1);
    await pass(SEARCH_PAUSE_MS);

    expect(vi.getTimerCount()).toBe(0);
  });

  it("takes no more characters than the engine takes as a text", () => {
    const { field } = setup();

    expect(field.maxLength).toBe(SEARCH_MOST_CHARACTERS);
    // The engine takes a kibibyte; a character is at most three bytes for each unit it counts.
    expect(SEARCH_MOST_CHARACTERS * 3).toBeLessThanOrEqual(1024);
  });
});

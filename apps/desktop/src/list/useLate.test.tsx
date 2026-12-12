import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useLate } from "./useLate";

describe("useLate", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  function passes(milliseconds: number) {
    act(() => {
      vi.advanceTimersByTime(milliseconds);
    });
  }

  it("says no until something has been so for the whole time, and yes from then on", () => {
    const { result } = renderHook(({ so }) => useLate(so, 300), { initialProps: { so: true } });
    expect(result.current).toBe(false);
    passes(299);
    expect(result.current).toBe(false);
    passes(1);
    expect(result.current).toBe(true);
    passes(10_000);
    expect(result.current).toBe(true);
  });

  it("says no of what was over in time, and counts anew when it is so again", () => {
    const { result, rerender } = renderHook(({ so }) => useLate(so, 300), {
      initialProps: { so: true },
    });
    passes(200);
    rerender({ so: false });
    passes(200);
    expect(result.current).toBe(false);

    // The time before the break does not count.
    rerender({ so: true });
    passes(299);
    expect(result.current).toBe(false);
    passes(1);
    expect(result.current).toBe(true);

    // And what was late is not late any more when it is over, at once.
    rerender({ so: false });
    expect(result.current).toBe(false);
    rerender({ so: true });
    expect(result.current).toBe(false);
  });

  it("runs no timer while it is not so, and none once the time has passed", () => {
    const { rerender } = renderHook(({ so }) => useLate(so, 300), { initialProps: { so: false } });
    expect(vi.getTimerCount()).toBe(0);
    rerender({ so: true });
    expect(vi.getTimerCount()).toBe(1);
    passes(300);
    expect(vi.getTimerCount()).toBe(0);
    rerender({ so: false });
    expect(vi.getTimerCount()).toBe(0);
  });
});

import { vi } from "vitest";

/**
 * Lets everything that is under way come to rest: the answers the fake engine has given are
 * taken, and what they led to is asked for and answered in turn. For tests whose timers are
 * the test's own (`vi.useFakeTimers`): no time passes.
 */
export async function settle(): Promise<void> {
  await vi.advanceTimersByTimeAsync(0);
}

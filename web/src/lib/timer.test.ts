import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { later } from "./timer";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

test("a timer runs once its time is up", () => {
  const run = vi.fn();
  later(run, 50);
  vi.advanceTimersByTime(49);
  expect(run).not.toHaveBeenCalled();
  vi.advanceTimersByTime(1);
  expect(run).toHaveBeenCalledOnce();
});

test("a timer cleared by its id never runs", () => {
  const run = vi.fn();
  const id = later(run, 50);
  expect(id).toBeGreaterThan(0);
  clearTimeout(id);
  vi.advanceTimersByTime(100);
  expect(run).not.toHaveBeenCalled();
});

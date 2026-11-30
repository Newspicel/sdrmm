import { afterEach, describe, expect, it, vi } from "vitest";
import { recordingOf } from "./NanoVnaPanel";
import { resonantSweep } from "./testdata";

afterEach(() => {
  vi.useRealTimers();
});

describe("recordingOf", () => {
  it("names a recording by when its sweep arrived, not when it is saved", () => {
    const sweep = resonantSweep(11);
    const at = new Date(2026, 0, 5, 10, 0).getTime();
    const later = at + 30 * 60_000;
    vi.useFakeTimers();
    vi.setSystemTime(at);
    const label = recordingOf(sweep, at)?.label;
    vi.setSystemTime(later);
    expect(recordingOf(sweep, at)?.label).toBe(label);
    expect(recordingOf(sweep, later)?.label).not.toBe(label);
  });

  it("has nothing to keep before a sweep", () => {
    expect(recordingOf(null, 0)).toBeNull();
  });
});

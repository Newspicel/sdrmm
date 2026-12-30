import { afterEach, describe, expect, it, vi } from "vitest";
import type { SendMode } from "../../lib/types";
import {
  type MicrophoneEvent,
  microphoneIdle,
  microphoneState,
  peakTicker,
  sends,
} from "./useMicrophone";

describe("sends", () => {
  it("sends push to talk on the key and the other modes without it", () => {
    expect(sends("push_to_talk", false)).toBe(false);
    expect(sends("push_to_talk", true)).toBe(true);
    expect(sends("voice_activity", false)).toBe(true);
    expect(sends("continuous", false)).toBe(true);
  });
});

describe("microphoneState", () => {
  const FAILED: readonly MicrophoneEvent[] = [{ type: "key" }, { type: "failed", error: "denied" }];
  const failed = (send: SendMode = "push_to_talk") =>
    FAILED.reduce(microphoneState, microphoneIdle(send));

  it("clears the error once the microphone opens", () => {
    expect(microphoneState(failed(), { type: "opened" }).error).toBeNull();
  });

  it("tries again on the next key press after a failed open", () => {
    const state = failed();
    expect(microphoneState(state, { type: "key" }).attempt).toBe(state.attempt + 1);
  });

  it("tries again on a new send mode after a failed open", () => {
    const state = failed("voice_activity");
    const next = microphoneState(state, { type: "send", send: "continuous" });
    expect(next.attempt).toBe(state.attempt + 1);
    expect(next.error).toBeNull();
  });

  it("leaves an open microphone alone on a key press or send mode", () => {
    const idle = microphoneIdle("voice_activity");
    expect(microphoneState(idle, { type: "key" }).attempt).toBe(0);
    expect(microphoneState(idle, { type: "send", send: "continuous" }).attempt).toBe(0);
  });
});

describe("peakTicker", () => {
  afterEach(() => vi.useRealTimers());

  it("publishes the loudest frame once a tick, not every frame", () => {
    vi.useFakeTimers();
    const published: number[] = [];
    const meter = peakTicker((peak) => published.push(peak));
    for (const peak of [0.2, 0.5, 0.1, 0.3, 0.4]) {
      meter.hold(peak);
    }
    expect(published).toEqual([]);
    vi.advanceTimersByTime(100);
    expect(published).toEqual([0.5]);
    vi.advanceTimersByTime(100);
    expect(published).toEqual([0.5, 0]);
    meter.stop();
    vi.advanceTimersByTime(300);
    expect(published).toHaveLength(2);
  });
});

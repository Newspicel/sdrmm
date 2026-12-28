import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaybackStatus } from "../lib/types";
import { render, update } from "../test/dom";
import { Playhead } from "./PlaybackTransport";

const RATE = 1_000;

function playing(over: Partial<PlaybackStatus> = {}) {
  const status = { position_samples: 0, total_samples: 600_000, paused: false, ...over };
  return (
    <Playhead
      status={status}
      sampleRate={RATE}
      looping={false}
      disabled={false}
      onSeek={() => {}}
    />
  );
}

const clock = (container: HTMLElement) => container.querySelector("span.tabular-nums")?.textContent;

describe("Playhead", () => {
  let hidden = false;

  beforeEach(() => {
    vi.useFakeTimers();
    hidden = false;
    vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("counts on while playing and rests while paused", async () => {
    const view = await render(playing());
    await update(() => vi.advanceTimersByTime(3_000));
    expect(clock(view.container)).toBe("0:03 / 10:00");

    await view.rerender(playing({ position_samples: 3_000, paused: true }));
    expect(vi.getTimerCount()).toBe(0);
    expect(clock(view.container)).toBe("0:03 / 10:00");
  });

  it("resumes where it stopped after a long pause", async () => {
    const view = await render(playing({ position_samples: 3_000, paused: true }));
    vi.advanceTimersByTime(60_000);
    await view.rerender(playing({ position_samples: 3_000 }));
    expect(clock(view.container)).toBe("0:03 / 10:00");
    await update(() => vi.advanceTimersByTime(1_000));
    expect(clock(view.container)).toBe("0:04 / 10:00");
  });

  it("stands still in a hidden tab and is right on its return", async () => {
    const { container } = await render(playing());
    hidden = true;
    await update(() => vi.advanceTimersByTime(20_000));
    expect(clock(container)).toBe("0:00 / 10:00");
    hidden = false;
    await update(() => document.dispatchEvent(new Event("visibilitychange")));
    expect(clock(container)).toBe("0:20 / 10:00");
  });
});

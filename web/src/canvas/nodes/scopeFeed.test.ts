import type { RefObject } from "react";
import { describe, expect, it } from "vitest";
import { FULL_VIEW } from "../../components/spectrumView";
import type { SpectrumFrame } from "../../lib/frame";
import type { ScopeLive } from "./scopeDisplay";
import {
  displayWindow,
  type FrameMeta,
  metaOf,
  newFeedState,
  resetTraces,
  SCOPE_PORT,
  spectrumListener,
  steadyMeta,
} from "./scopeFeed";

const FRAME = {
  centerHz: 100_000_000,
  spanHz: 2_000_000,
  dbMin: -95,
  dbMax: -25,
  floorDb: -92,
  bins: new Uint8Array(8),
} as unknown as SpectrumFrame;

describe("scope feed", () => {
  it("taps the IQ port the scope face draws", () => {
    expect(SCOPE_PORT).toBe("iq");
  });

  it("reads the frame's own range until a manual one is held", () => {
    const meta = metaOf(FRAME);
    expect(meta).toEqual({
      centerHz: 100_000_000,
      spanHz: 2_000_000,
      dbMin: -95,
      dbMax: -25,
      floorDb: -92,
    });
    expect(displayWindow(meta, null)).toEqual({ min: -95, max: -25 });
    expect(displayWindow(meta, { min: -80, max: -40 })).toEqual({ min: -80, max: -40 });
  });

  it("holds still until a level moves a whole step or the band changes", () => {
    const held = metaOf(FRAME);
    const drift = { ...held, floorDb: held.floorDb + 0.9, dbMax: held.dbMax - 0.9 };
    expect(steadyMeta(held, drift)).toBe(held);
    for (const moved of [
      { ...held, floorDb: held.floorDb - 1 },
      { ...held, dbMin: held.dbMin + 1 },
      { ...held, centerHz: held.centerHz + 1 },
      { ...held, spanHz: held.spanHz / 2 },
    ]) {
      expect(steadyMeta(held, moved)).toBe(moved);
    }
    expect(steadyMeta(null, held)).toBe(held);
  });

  it("falls back to a readable range before the first frame", () => {
    expect(displayWindow(null, null)).toEqual({ min: -100, max: -20 });
  });

  it("publishes the new centre on the first frame after a retune", () => {
    const live: RefObject<ScopeLive> = {
      current: { view: FULL_VIEW, modes: [], range: null, average: 1 },
    };
    const metas: FrameMeta[] = [];
    const density = { current: null };
    const onMeta = (meta: FrameMeta) => metas.push(meta);
    const listen = spectrumListener("scope1", newFeedState(null), live, density, onMeta);
    listen(FRAME);
    listen(FRAME);
    listen({ ...FRAME, centerHz: 101_000_000 });
    expect(metas.map((meta) => meta.centerHz)).toEqual([100_000_000, 101_000_000]);
  });

  it("starts the held traces again after a reset", () => {
    const live: RefObject<ScopeLive> = {
      current: { view: FULL_VIEW, modes: ["peak"], range: null, average: 1 },
    };
    const state = newFeedState(null);
    const listen = spectrumListener("scope1", state, live, { current: null }, () => {});
    listen({ ...FRAME, bins: new Uint8Array(8).fill(255) });
    expect(state.traces?.peak[0]).toBe(-25);
    resetTraces(state);
    expect(state.traces).toBeNull();
    listen(FRAME);
    expect(state.traces?.peak[0]).toBe(-95);
  });
});

import { type RefObject, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ReadoutHold } from "../../components/readoutHold";
import {
  alignHistory,
  type FrameKey,
  historyLevels,
  retuneAction,
  rowLevel,
  seedRows,
} from "../../components/spectrumAlign";
import {
  accumulateTraces,
  type DbWindow,
  dequantize,
  frameWindow,
  requantize,
  type TraceMode,
  type TraceState,
  traceOf,
} from "../../components/spectrumTraces";
import { FULL_VIEW, viewWidth } from "../../components/spectrumView";
import { quantizeDb, VideoAverage } from "../../components/videoAverage";
import { createDrawLoop, type DrawLoop } from "../../gl/drawLoop";
import { attachWaterfall, type WaterfallView } from "../../gl/waterfall";
import type { SpectrumFrame } from "../../lib/frame";
import { SPECTRUM_SIGNAL_MARGIN_DB } from "../../lib/limits";
import { SPECTRUM_MAX_BINS, spectrumHub } from "../../lib/spectrum";
import type { DeviceSet } from "../../lib/types";
import type { IqLane } from "../lanes";
import type { ScopeDisplay, ScopeLive } from "./scopeDisplay";
import {
  DensityLayer,
  drawPlot,
  type PlotFrame,
  type PlotOptions,
  type PlotTrace,
  rollOffShare,
} from "./scopePlot";

export const SCOPE_PORT = "iq";

const EMPTY_WINDOW: DbWindow = { min: -100, max: -20 };

export interface FrameMeta {
  centerHz: number;
  spanHz: number;
  dbMin: number;
  dbMax: number;
  floorDb: number;
}

export interface FeedState {
  renderer: WaterfallView | null;
  frame: SpectrumFrame | null;
  liveDb: Float32Array | null;
  row: Uint8Array | null;
  key: FrameKey | null;
  traces: TraceState | null;
  clean: number | null;
  rate: number | null;
  reseed: number;
  loop: DrawLoop | null;
  shown: Float32Array | null;
  readonly readout: ReadoutHold;
  readonly video: VideoAverage;
}

export interface WaterfallBox {
  top: number;
  height: number;
  width: number;
}

export interface ScopeFeed {
  meta: FrameMeta | null;
  glError: string | null;
  waterfall: WaterfallBox;
  /** The window the newest frame draws in, which `meta` may trail by a step. */
  liveWindow: () => DbWindow;
  scheduleReseed: () => void;
  resetTraces: () => void;
}

export function newFeedState(seed: SpectrumFrame | null): FeedState {
  return {
    renderer: null,
    frame: seed,
    liveDb: null,
    row: null,
    key: null,
    traces: null,
    clean: null,
    rate: null,
    reseed: 0,
    loop: null,
    shown: null,
    readout: new ReadoutHold(),
    video: new VideoAverage(),
  };
}

/// Drops the held peak, min and average, so they start again from the next frame.
export function resetTraces(state: FeedState): void {
  state.traces = null;
  state.loop?.invalidate();
}

export function metaOf(frame: SpectrumFrame): FrameMeta {
  return {
    centerHz: frame.centerHz,
    spanHz: frame.spanHz,
    dbMin: frame.dbMin,
    dbMax: frame.dbMax,
    floorDb: frame.floorDb,
  };
}

/** Levels a reading has to move before the face redraws for it, so a noisy floor holds still. */
const META_STEP_DB = 1;

function still(from: number, to: number): boolean {
  return Math.abs(from - to) < META_STEP_DB;
}

/** `held`, unless `next` shows another span or a level that moved. */
export function steadyMeta(held: FrameMeta | null, next: FrameMeta): FrameMeta {
  if (held === null || held.centerHz !== next.centerHz || held.spanHz !== next.spanHz) {
    return next;
  }
  return still(held.floorDb, next.floorDb) &&
    still(held.dbMin, next.dbMin) &&
    still(held.dbMax, next.dbMax)
    ? held
    : next;
}

export function displayWindow(meta: FrameMeta | null, held: DbWindow | null): DbWindow {
  if (held !== null) {
    return held;
  }
  return meta === null ? EMPTY_WINDOW : { min: meta.dbMin, max: meta.dbMax };
}

function frameKeyOf(frame: SpectrumFrame): FrameKey {
  return { centerHz: frame.centerHz, spanHz: frame.spanHz, bins: frame.bins.length };
}

function waterfallRow(
  frame: SpectrumFrame,
  shown: Float32Array,
  raw: Float32Array,
  held: DbWindow | null,
  scratch: Uint8Array | null,
): Uint8Array {
  if (shown !== raw) {
    return quantizeDb(shown, held ?? frameWindow(frame), scratch);
  }
  return held === null ? frame.bins : requantize(frame.bins, frameWindow(frame), held, scratch);
}

interface PaintScratch {
  readonly frame: PlotFrame;
  readonly window: DbWindow;
  readonly traces: PlotTrace[];
  readonly slots: Record<TraceMode, PlotTrace>;
  readonly options: PlotOptions;
}

function newPaintScratch(): PaintScratch {
  const frame: PlotFrame = { centerHz: 0, spanHz: 0, signalDb: 0, db: new Float32Array(0) };
  const window: DbWindow = { ...EMPTY_WINDOW };
  const traces: PlotTrace[] = [];
  const slot = (mode: TraceMode): PlotTrace => ({ mode, db: frame.db });
  return {
    frame,
    window,
    traces,
    slots: { peak: slot("peak"), average: slot("average"), min: slot("min") },
    options: { frame: null, view: FULL_VIEW, window, traces, density: null },
  };
}

function fillWindow(out: DbWindow, from: DbWindow | SpectrumFrame): void {
  out.min = "min" in from ? from.min : from.dbMin;
  out.max = "max" in from ? from.max : from.dbMax;
}

function plotSource(
  scratch: PaintScratch,
  frame: SpectrumFrame | null,
  liveDb: Float32Array | null,
  held: DbWindow | null,
): PlotFrame | null {
  if (frame === null || liveDb === null) {
    fillWindow(scratch.window, held ?? EMPTY_WINDOW);
    return null;
  }
  fillWindow(scratch.window, held ?? frame);
  const out = scratch.frame;
  out.centerHz = frame.centerHz;
  out.spanHz = frame.spanHz;
  out.signalDb = frame.floorDb + SPECTRUM_SIGNAL_MARGIN_DB;
  out.db = liveDb;
  return out;
}

function overlays(
  scratch: PaintScratch,
  traces: TraceState | null,
  modes: readonly TraceMode[],
  frame: PlotFrame | null,
): void {
  const shown = scratch.traces;
  shown.length = 0;
  if (traces === null || frame === null) {
    return;
  }
  for (const mode of modes) {
    const db = traceOf(traces, mode);
    if (db.length === frame.db.length) {
      const slot = scratch.slots[mode];
      slot.db = db;
      shown.push(slot);
    }
  }
}

interface TraceInputs {
  state: FeedState;
  live: ScopeLive;
  cursor: number | null;
  density: DensityLayer | null;
}

/// Paints the trace once and tells whether the next frame is needed: only while the cursor
/// readout is live. The trace moves at the spectrum's own rate, so an idle scope costs no
/// frames between spectra.
function paintTrace(canvas: HTMLCanvasElement, scratch: PaintScratch, input: TraceInputs): boolean {
  const { state, live, cursor, density } = input;
  const frame = plotSource(scratch, state.frame, state.shown, live.range);
  overlays(scratch, state.traces, live.modes, frame);
  const options = scratch.options;
  options.frame = frame;
  options.view = live.view;
  options.density = density;
  options.cursor = cursor;
  options.readout = state.readout;
  options.rollOff = frame === null ? 0 : rollOffShare(state.clean, state.rate, frame.spanHz);
  drawPlot(canvas, options);
  return cursor !== null;
}

function seedHistory(node: string, state: FeedState, held: DbWindow | null): void {
  const past = spectrumHub.history(node, SCOPE_PORT);
  if (past.count === 0) {
    return;
  }
  state.renderer?.seed(
    seedRows(past, state.frame, held),
    past.count,
    past.bins,
    historyLevels(past, held),
  );
}

export function spectrumListener(
  node: string,
  state: FeedState,
  live: RefObject<ScopeLive>,
  density: RefObject<DensityLayer | null>,
  onMeta: (meta: FrameMeta) => void,
): (frame: SpectrumFrame) => void {
  let count = 0;
  return (frame) => {
    const key = frameKeyOf(frame);
    const action = retuneAction(state.key, key);
    state.key = key;
    state.frame = frame;
    const held = live.current.range;
    const window = held ?? frameWindow(frame);
    state.liveDb = dequantize(frame, state.liveDb);
    if (action.kind !== "none") {
      state.video.reset();
    }
    const db = state.video.apply(state.liveDb, live.current.average);
    state.shown = db;
    let seeded = false;
    if (action.kind !== "none") {
      state.traces = null;
      density.current?.clear();
      if (action.kind === "shift") {
        state.renderer?.shiftRows(action.delta);
      } else {
        const rows = spectrumHub.history(node, SCOPE_PORT);
        if (rows.count > 0) {
          state.renderer?.seed(
            alignHistory(rows, { centerHz: frame.centerHz, spanHz: frame.spanHz }, held),
            rows.count,
            rows.bins,
            historyLevels(rows, held),
          );
          seeded = true;
        }
      }
    }
    if (!seeded) {
      state.row = waterfallRow(frame, db, state.liveDb, held, state.row);
      state.renderer?.pushRow(state.row, rowLevel(window, frame.floorDb, Date.now()));
    }
    const modes = live.current.modes;
    if (modes.length > 0) {
      state.traces = accumulateTraces(state.traces, db, modes);
    } else if (state.traces !== null) {
      state.traces = null;
    }
    density.current?.add(db, live.current.view, window);
    state.loop?.invalidate();
    count += 1;
    if (count === 1 || action.kind !== "none" || count % 8 === 0) {
      onMeta(metaOf(frame));
    }
  };
}

export function useScopeFeed(input: {
  node: string;
  set: DeviceSet | null;
  source: IqLane | null;
  active: boolean;
  display: ScopeDisplay;
  traceRef: RefObject<HTMLCanvasElement | null>;
  waterfallRef: RefObject<HTMLCanvasElement | null>;
  hoverRef: RefObject<number | null>;
  densityRef: RefObject<DensityLayer | null>;
}): ScopeFeed {
  const { node, set, source, active, display, traceRef, waterfallRef, hoverRef, densityRef } =
    input;
  const live = display.live;
  const setId = set?.id ?? null;
  const [seedFrame] = useState<SpectrumFrame | null>(() =>
    setId === null ? null : spectrumHub.latest(node, SCOPE_PORT),
  );
  const stateRef = useRef<FeedState>(newFeedState(seedFrame));
  const [meta, setMeta] = useState<FrameMeta | null>(() =>
    seedFrame === null ? null : metaOf(seedFrame),
  );
  const [glError, setGlError] = useState<string | null>(null);
  const [waterfall, setWaterfall] = useState<WaterfallBox>({ top: 0, height: 0, width: 0 });

  useLayoutEffect(() => {
    const state = stateRef.current;
    state.clean = source?.virtual === undefined ? (set?.capabilities.clean_fraction ?? null) : null;
    state.rate = set?.settings.sample_rate ?? null;
    if (!active) {
      hoverRef.current = null;
    }
    state.loop?.invalidate();
  });

  useEffect(() => {
    const state = stateRef.current;
    const canvas = waterfallRef.current;
    if (canvas === null) {
      return;
    }
    const renderer = attachWaterfall(canvas, setGlError);
    state.renderer = renderer;
    return () => {
      if (state.reseed !== 0) {
        cancelAnimationFrame(state.reseed);
        state.reseed = 0;
      }
      renderer.dispose();
      state.renderer = null;
    };
  }, [waterfallRef]);

  useEffect(() => {
    stateRef.current.renderer?.setColormap(display.colormap);
  }, [display.colormap]);

  useEffect(() => {
    stateRef.current.renderer?.setWindow(display.view.start, viewWidth(display.view));
  }, [display.view]);

  useEffect(() => {
    if (setId === null) {
      return;
    }
    const state = stateRef.current;
    seedHistory(node, state, live.current.range);
    state.key = state.frame === null ? null : frameKeyOf(state.frame);
    return spectrumHub.subscribe(
      node,
      SCOPE_PORT,
      spectrumListener(node, state, live, densityRef, (next) =>
        setMeta((held) => steadyMeta(held, next)),
      ),
      { bins: SPECTRUM_MAX_BINS, overlap: display.overlap },
    );
  }, [setId, node, live, densityRef, display.overlap]);

  useEffect(() => {
    const canvas = traceRef.current;
    if (canvas === null) {
      return;
    }
    const state = stateRef.current;
    const scratch = newPaintScratch();
    const inputs: TraceInputs = { state, live: live.current, cursor: null, density: null };
    const loop = createDrawLoop(canvas, () => {
      inputs.live = live.current;
      inputs.cursor = hoverRef.current;
      inputs.density = densityRef.current;
      return paintTrace(canvas, scratch, inputs);
    });
    state.loop = loop;
    return () => {
      loop.dispose();
      state.loop = null;
    };
  }, [live, traceRef, hoverRef, densityRef]);

  useEffect(() => {
    if (!display.phosphor) {
      densityRef.current = null;
      return;
    }
    const layer = new DensityLayer(display.colormap);
    densityRef.current = layer;
    return () => {
      if (densityRef.current === layer) {
        densityRef.current = null;
      }
    };
  }, [densityRef, display.phosphor, display.colormap]);

  useEffect(() => {
    const canvas = waterfallRef.current;
    if (canvas === null) {
      return;
    }
    const measure = () =>
      setWaterfall({
        top: canvas.offsetTop,
        height: canvas.clientHeight,
        width: canvas.clientWidth,
      });
    const observer = new ResizeObserver(measure);
    observer.observe(canvas);
    measure();
    return () => observer.disconnect();
  }, [waterfallRef]);

  return {
    meta,
    glError,
    waterfall,
    resetTraces: () => resetTraces(stateRef.current),
    liveWindow: () => {
      const { frame } = stateRef.current;
      return displayWindow(frame === null ? null : metaOf(frame), null);
    },
    scheduleReseed: () => {
      const state = stateRef.current;
      if (state.reseed !== 0 || setId === null) {
        return;
      }
      state.reseed = requestAnimationFrame(() => {
        state.reseed = 0;
        seedHistory(node, state, live.current.range);
      });
    },
  };
}

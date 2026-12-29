import {
  FULL_VIEW,
  frequencyTicks,
  niceStep,
  type SpectrumView,
  viewWidth,
} from "../../components/spectrumView";
import type { AtlasPanorama, Emitter, EmitterState } from "../../lib/types";

export const MAP_W = 1000;
export const MAP_H = 220;
export const BUSY_H = 8;
export const CAP_H = 6;
const PLOT_H = MAP_H - BUSY_H;
const MIN_SPAN_DB = 20;
const MIN_VIEW_HZ = 10_000;
const MIN_MARK = 3;
const MHZ = 1e6;
const TICKS = 6;
const MAX_DECIMALS = 4;

/** The stretch of the band a map shows. */
export interface View {
  startHz: number;
  stopHz: number;
}

export interface LevelSpan {
  floor: number;
  ceil: number;
}

export interface Busy {
  x: number;
  width: number;
  share: number;
}

export interface TickMark {
  label: string;
  at: number;
}

export interface Mark {
  emitter: Emitter;
  x: number;
  width: number;
}

const round = (value: number): number => Math.round(value * 10) / 10;

const clamp01 = (value: number): number => Math.min(1, Math.max(0, value));

/** The stretch of `band` that `shown` covers, in Hz. */
export function hzView(band: View, shown: SpectrumView): View {
  const width = band.stopHz - band.startHz;
  return {
    startHz: band.startHz + shown.start * width,
    stopHz: band.startHz + shown.end * width,
  };
}

/** The share of `band` that `view` covers, the whole band when they do not meet. */
export function shareView(band: View, view: View): SpectrumView {
  const width = band.stopHz - band.startHz;
  const start = clamp01((view.startHz - band.startHz) / width);
  const end = clamp01((view.stopHz - band.startHz) / width);
  return end > start ? { start, end } : FULL_VIEW;
}

/** The narrowest share of `band` a map closes in on: a channel's width. */
export function leastShare(band: View): number {
  return Math.min(1, MIN_VIEW_HZ / (band.stopHz - band.startHz));
}

/** The levels the traces are drawn between, on whole tens of dB. */
export function levelSpan(panorama: AtlasPanorama | null): LevelSpan | null {
  let low = Number.POSITIVE_INFINITY;
  let high = Number.NEGATIVE_INFINITY;
  for (const db of [...(panorama?.latest ?? []), ...(panorama?.hold ?? [])]) {
    if (db != null) {
      low = Math.min(low, db);
      high = Math.max(high, db);
    }
  }
  if (!Number.isFinite(low)) {
    return null;
  }
  const floor = Math.floor(low / 10) * 10;
  return { floor, ceil: Math.max(Math.ceil(high / 10) * 10, floor + MIN_SPAN_DB) };
}

export function xOf(hz: number, view: View): number {
  return ((hz - view.startHz) / (view.stopHz - view.startHz)) * MAP_W;
}

function yOf(db: number, span: LevelSpan): number {
  const share = (db - span.floor) / (span.ceil - span.floor);
  return PLOT_H * (1 - Math.min(1, Math.max(0, share)));
}

/** One trace as steps, a bin wide each, broken where a bin was never swept. */
export function tracePath(
  values: readonly (number | null)[],
  panorama: Pick<AtlasPanorama, "first_hz" | "step_hz">,
  view: View,
  span: LevelSpan,
): string {
  let path = "";
  let open = false;
  values.forEach((db, index) => {
    if (db == null) {
      open = false;
      return;
    }
    const from = round(xOf(panorama.first_hz + index * panorama.step_hz, view));
    const to = round(xOf(panorama.first_hz + (index + 1) * panorama.step_hz, view));
    path += `${open ? "L" : "M"}${from} ${round(yOf(db, span))}H${to}`;
    open = true;
  });
  return path;
}

/** The bins that stood over the noise in some round, with the share of rounds they did. */
export function busyBins(panorama: AtlasPanorama | null, view: View): Busy[] {
  if (panorama === null) {
    return [];
  }
  const width = round((panorama.step_hz / (view.stopHz - view.startHz)) * MAP_W);
  return panorama.occupancy.flatMap((share, index) =>
    share != null && share > 0
      ? [{ x: round(xOf(panorama.first_hz + index * panorama.step_hz, view)), width, share }]
      : [],
  );
}

/** The signals in view, each as wide as it is on the air and never too thin to hit. */
export function marksIn(emitters: readonly Emitter[], view: View): Mark[] {
  const perHz = MAP_W / (view.stopHz - view.startHz);
  return emitters.flatMap((emitter) => {
    const half = emitter.bandwidth_hz / 2;
    if (emitter.frequency_hz + half < view.startHz || emitter.frequency_hz - half > view.stopHz) {
      return [];
    }
    const width = Math.max(MIN_MARK, emitter.bandwidth_hz * perHz);
    return [
      { emitter, x: round(xOf(emitter.frequency_hz, view) - width / 2), width: round(width) },
    ];
  });
}

function decimalsOf(stepMhz: number): number {
  let decimals = 0;
  while (
    decimals < MAX_DECIMALS &&
    Math.abs(stepMhz * 10 ** decimals - Math.round(stepMhz * 10 ** decimals)) > 1e-6
  ) {
    decimals += 1;
  }
  return decimals;
}

/** Round frequencies along the map in MHz, with as many decimals as their spacing needs. */
export function tickMarks(band: View, shown: SpectrumView, target = TICKS): TickMark[] {
  const span = band.stopHz - band.startHz;
  const decimals = decimalsOf(niceStep((span * viewWidth(shown)) / target) / MHZ);
  return frequencyTicks(band.startHz + span / 2, span, shown, target).map(({ hz, at }) => ({
    label: (hz / MHZ).toFixed(decimals),
    at,
  }));
}

/** The share of rounds a signal was found in, as the atlas weighs it. */
export function presence(emitter: Emitter): number {
  return emitter.rounds_seen / (Math.max(emitter.rounds_looked, emitter.rounds_seen) + 1);
}

/** How a signal is drawn by its state: its width over the plot, and a cap that carries the colour. */
export const MARK_TONE: Record<EmitterState, { body: string; cap: string }> = {
  seen: { body: "fill-ink-faint/10", cap: "fill-ink-faint" },
  new: { body: "fill-warn/25", cap: "fill-warn" },
  known: { body: "fill-ok/15", cap: "fill-ok" },
  quiet: { body: "fill-ink-dim/10", cap: "fill-ink-dim/40" },
  gone: { body: "fill-transparent", cap: "fill-ink-faint/40" },
};

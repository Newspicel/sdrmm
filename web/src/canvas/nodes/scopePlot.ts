import { formatMhz } from "../../components/format";
import {
  addDensity,
  clearDensity,
  createDensity,
  type DensityGrid,
  decayDensity,
  densityToImage,
} from "../../components/persistence";
import type { ReadoutHold } from "../../components/readoutHold";
import { type DbWindow, type TraceMode, traceUnit } from "../../components/spectrumTraces";
import {
  decibelTicks,
  frequencyTicks,
  type SpectrumView,
  spanToOffset,
  spanToView,
  viewToSpan,
  viewWidth,
} from "../../components/spectrumView";
import type { Palette } from "../../gl/colormap";
import { pixelRatio, zoomOf } from "../../gl/raster";
import { token } from "../../lib/tokens";

export const AXIS_H = 16;
const TRACE_FILL_ALPHA = 0.2;
const BAND_FILL_ALPHA = 0.3;
const ROLL_OFF_ALPHA = 0.14;
const RATE_MATCH = 0.01;
const scratch = emptyPoints();

export const TRACE_INK: Record<TraceMode, string> = {
  peak: "plot-hold",
  average: "plot-ink",
  min: "plot-ink-dim",
};

export interface PlotTrace {
  mode: TraceMode;
  db: Float32Array;
}

export interface PlotFrame {
  centerHz: number;
  spanHz: number;
  signalDb: number;
  db: Float32Array;
}

export interface PlotOptions {
  frame: PlotFrame | null;
  view: SpectrumView;
  window: DbWindow;
  traces: readonly PlotTrace[];
  density: DensityLayer | null;
  cursor?: number | null;
  readout?: ReadoutHold;
  offsetAxis?: boolean;
  rollOff?: number;
}

export function rollOffShare(
  cleanFraction: number | null,
  sampleRateHz: number | null,
  spanHz: number,
): number {
  if (cleanFraction === null || sampleRateHz === null || !(sampleRateHz > 0)) {
    return 0;
  }
  if (!(cleanFraction > 0 && cleanFraction < 1)) {
    return 0;
  }
  if (Math.abs(spanHz - sampleRateHz) > sampleRateHz * RATE_MATCH) {
    return 0;
  }
  return (1 - cleanFraction) / 2;
}

export function readoutAt(
  frame: PlotFrame,
  view: SpectrumView,
  at: number,
): { hz: number; db: number; bin: number } | null {
  if (at < 0 || at > 1 || frame.db.length === 0 || !(frame.spanHz > 0)) {
    return null;
  }
  const fraction = viewToSpan(view, at);
  const hz = frame.centerHz + spanToOffset(fraction, frame.spanHz);
  const index = Math.min(
    frame.db.length - 1,
    Math.max(0, Math.round(fraction * (frame.db.length - 1))),
  );
  return { hz, db: frame.db[index] ?? Number.NEGATIVE_INFINITY, bin: index };
}

export class GridBitmap {
  private readonly canvas = document.createElement("canvas");
  private readonly ctx: CanvasRenderingContext2D | null;
  private readonly image: ImageData;
  private dirty = true;

  constructor(
    readonly width: number,
    readonly height: number,
  ) {
    this.canvas.width = width;
    this.canvas.height = height;
    this.ctx = this.canvas.getContext("2d");
    this.image = new ImageData(width, height);
  }

  invalidate(): void {
    this.dirty = true;
  }

  blit(
    ctx: CanvasRenderingContext2D,
    box: { x: number; y: number; w: number; h: number },
    recolour: (out: Uint8ClampedArray) => void,
  ): void {
    if (this.ctx === null) {
      return;
    }
    if (this.dirty) {
      recolour(this.image.data);
      this.ctx.putImageData(this.image, 0, 0);
      this.dirty = false;
    }
    ctx.imageSmoothingEnabled = true;
    ctx.drawImage(this.canvas, box.x, box.y, box.w, box.h);
  }
}

export class DensityLayer {
  readonly grid: DensityGrid = createDensity();
  private readonly bitmap: GridBitmap;
  private colormap: Palette;

  constructor(colormap: Palette) {
    this.colormap = colormap;
    this.bitmap = new GridBitmap(this.grid.width, this.grid.height);
  }

  setColormap(name: Palette): void {
    if (name !== this.colormap) {
      this.colormap = name;
      this.bitmap.invalidate();
    }
  }

  add(db: Float32Array, view: SpectrumView, window: DbWindow): void {
    decayDensity(this.grid);
    addDensity(this.grid, db, view, window);
    this.bitmap.invalidate();
  }

  clear(): void {
    clearDensity(this.grid);
    this.bitmap.invalidate();
  }

  blit(ctx: CanvasRenderingContext2D, width: number, height: number): void {
    this.bitmap.blit(ctx, { x: 0, y: 0, w: width, h: height }, (out) =>
      densityToImage(this.grid, this.colormap, out),
    );
  }
}

export const PLOT_FONT = '10px "JetBrains Mono Variable", ui-monospace, Menlo, monospace';

export interface PreparedCanvas {
  ctx: CanvasRenderingContext2D;
  width: number;
  height: number;
}

export function prepareCanvas(canvas: HTMLCanvasElement): PreparedCanvas | null {
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  if (width === 0 || height === 0) {
    return null;
  }
  const rect = canvas.getBoundingClientRect();
  const ratio = pixelRatio(window.devicePixelRatio, zoomOf(rect.width, width));
  const w = Math.round(width * ratio);
  const h = Math.round(height * ratio);
  if (canvas.width !== w || canvas.height !== h) {
    canvas.width = w;
    canvas.height = h;
  }
  const ctx = canvas.getContext("2d");
  if (ctx === null) {
    return null;
  }
  ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
  ctx.clearRect(0, 0, width, height);
  return { ctx, width, height };
}

export function drawPlot(canvas: HTMLCanvasElement | null, options: PlotOptions): void {
  if (canvas === null) {
    return;
  }
  const prepared = prepareCanvas(canvas);
  if (prepared === null) {
    return;
  }
  const { ctx, width, height } = prepared;
  const { view, window: dbWindow } = options;
  if (!(dbWindow.max > dbWindow.min)) {
    return;
  }
  const frame = options.frame !== null && options.frame.db.length >= 2 ? options.frame : null;
  const plotH = Math.max(1, height - AXIS_H);
  ctx.font = PLOT_FONT;
  ctx.textBaseline = "middle";
  ctx.lineWidth = 1;
  const offsetAxis = options.offsetAxis === true;
  if (frame === null) {
    drawGrid(ctx, null, view, dbWindow, width, height, plotH, offsetAxis);
    return;
  }

  options.density?.blit(ctx, width, plotH);
  drawGrid(ctx, frame, view, dbWindow, width, height, plotH, offsetAxis);
  drawRollOff(ctx, view, options.rollOff ?? 0, width, plotH);

  ctx.lineJoin = "round";
  for (const trace of options.traces) {
    ctx.strokeStyle = token(TRACE_INK[trace.mode]);
    ctx.lineWidth = 1;
    linePath(ctx, tracePoints(trace.db, view, width, frame.signalDb, scratch), plotH, dbWindow);
    ctx.stroke();
  }

  const points = tracePoints(frame.db, view, width, frame.signalDb, scratch);
  const ink = token("plot-trace");
  ctx.fillStyle = ink;
  ctx.globalAlpha = BAND_FILL_ALPHA;
  bandPath(ctx, points, plotH, dbWindow);
  ctx.fill();
  ctx.strokeStyle = ink;
  ctx.lineWidth = 1.25;
  ctx.globalAlpha = 1;
  linePath(ctx, points, plotH, dbWindow);
  ctx.stroke();
  ctx.lineTo(width, plotH);
  ctx.lineTo(0, plotH);
  ctx.closePath();
  ctx.globalAlpha = TRACE_FILL_ALPHA;
  ctx.fill();
  ctx.globalAlpha = 1;

  const cursor = options.cursor ?? null;
  if (cursor !== null) {
    drawCursor(ctx, frame, view, cursor, width, plotH, options.readout);
  }
}

function drawRollOff(
  ctx: CanvasRenderingContext2D,
  view: SpectrumView,
  share: number,
  width: number,
  plotH: number,
): void {
  if (!(share > 0)) {
    return;
  }
  ctx.fillStyle = token("plot-ink-dim");
  ctx.globalAlpha = ROLL_OFF_ALPHA;
  const edges: readonly (readonly [number, number])[] = [
    [0, share],
    [1 - share, 1],
  ];
  for (const [from, to] of edges) {
    const left = Math.max(0, spanToView(view, from) * width);
    const right = Math.min(width, spanToView(view, to) * width);
    if (right > left) {
      ctx.fillRect(left, 0, right - left, plotH);
    }
  }
  ctx.globalAlpha = 1;
}

function drawCursor(
  ctx: CanvasRenderingContext2D,
  frame: PlotFrame,
  view: SpectrumView,
  at: number,
  width: number,
  plotH: number,
  hold: ReadoutHold | undefined,
): void {
  const readout = readoutAt(frame, view, at);
  if (readout === null) {
    return;
  }
  const x = Math.round(at * width) + 0.5;
  ctx.strokeStyle = token("plot-ink-dim");
  ctx.globalAlpha = 0.9;
  ctx.beginPath();
  ctx.moveTo(x, 0);
  ctx.lineTo(x, plotH);
  ctx.stroke();
  ctx.globalAlpha = 1;
  const db = hold?.read(readout.bin, readout.db, performance.now()) ?? readout.db;
  const level = Number.isFinite(db) ? `  ${db.toFixed(1)} dBFS` : "";
  const text = `${formatMhz(readout.hz)}${level}`;
  const w = ctx.measureText(text).width + 8;
  const left = x + 6 + w > width ? x - 6 - w : x + 6;
  ctx.fillStyle = token("plot-bg");
  ctx.globalAlpha = 0.85;
  ctx.fillRect(left, 4, w, 14);
  ctx.globalAlpha = 1;
  ctx.fillStyle = token("plot-ink");
  ctx.textAlign = "left";
  ctx.fillText(text, left + 4, 11);
}

export interface GridColumn {
  at: number;
  label: string | null;
}

/// Without a frame the columns still divide the plot evenly, so an idle scope keeps its grid.
export function gridColumns(
  frame: PlotFrame | null,
  view: SpectrumView,
  width: number,
  offsetAxis: boolean,
): GridColumn[] {
  const count = Math.max(2, Math.floor(width / 110));
  if (frame === null) {
    return Array.from({ length: count - 1 }, (_, i) => ({ at: (i + 1) / count, label: null }));
  }
  const visible = frame.spanHz * viewWidth(view);
  return frequencyTicks(frame.centerHz, frame.spanHz, view, count).map((tick) => ({
    at: tick.at,
    label: offsetAxis ? formatOffset(tick.hz - frame.centerHz) : formatTick(tick.hz, visible),
  }));
}

function drawGrid(
  ctx: CanvasRenderingContext2D,
  frame: PlotFrame | null,
  view: SpectrumView,
  dbWindow: DbWindow,
  width: number,
  height: number,
  plotH: number,
  offsetAxis: boolean,
): void {
  ctx.strokeStyle = token("plot-grid");
  ctx.fillStyle = token("plot-ink-dim");
  const levels = decibelTicks(dbWindow.min, dbWindow.max, 4).map((db) => ({
    db,
    y: Math.round(plotH * (1 - traceUnit(db, dbWindow))) + 0.5,
  }));
  for (const { y } of levels) {
    ctx.beginPath();
    ctx.moveTo(0, y);
    ctx.lineTo(width, y);
    ctx.stroke();
  }

  ctx.textAlign = "center";
  for (const { at, label } of gridColumns(frame, view, width, offsetAxis)) {
    const x = Math.round(at * width) + 0.5;
    ctx.beginPath();
    ctx.moveTo(x, 0);
    ctx.lineTo(x, plotH);
    ctx.stroke();
    if (label === null) {
      continue;
    }
    const half = ctx.measureText(label).width / 2;
    if (x - half >= 2 && x + half <= width - 2) {
      ctx.fillText(label, x, height - AXIS_H / 2);
    }
  }
  ctx.textAlign = "left";
  for (const { db, y } of levels) {
    if (y > (offsetAxis ? 24 : 12) && y < plotH - 4) {
      backedLabel(ctx, db.toFixed(0), 4, y - 7);
    }
  }
  if (offsetAxis) {
    ctx.fillText("dBFS", 4, 8);
    ctx.textAlign = "right";
    ctx.fillText("kHz", width - 4, 8);
    ctx.textAlign = "left";
  }

  const centerAt = spanToView(view, 0.5);
  if (centerAt >= 0 && centerAt <= 1) {
    const x = Math.round(centerAt * width) + 0.5;
    ctx.strokeStyle = token("plot-ink-dim");
    ctx.globalAlpha = 0.7;
    ctx.setLineDash([2, 4]);
    ctx.beginPath();
    ctx.moveTo(x, 0);
    ctx.lineTo(x, plotH);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.globalAlpha = 1;
  }
}

export interface TracePoints {
  xs: Float32Array;
  low: Float32Array;
  high: Float32Array;
  line: Float32Array;
  count: number;
}

export function emptyPoints(): TracePoints {
  return {
    xs: new Float32Array(0),
    low: new Float32Array(0),
    high: new Float32Array(0),
    line: new Float32Array(0),
    count: 0,
  };
}

function ensure(points: TracePoints, size: number): void {
  if (points.xs.length < size) {
    points.xs = new Float32Array(size);
    points.low = new Float32Array(size);
    points.high = new Float32Array(size);
    points.line = new Float32Array(size);
  }
}

export function tracePoints(
  db: Float32Array,
  view: SpectrumView,
  width: number,
  signalDb: number,
  points: TracePoints = emptyPoints(),
): TracePoints {
  const n = db.length;
  const first = view.start * (n - 1);
  const last = view.end * (n - 1);
  if (n < 2 || width < 1 || !(last > first)) {
    points.count = 0;
    return points;
  }
  if (last - first < width) {
    binPoints(db, first, last, width, points);
  } else {
    pixelPoints(db, first, last, width, signalDb, points);
  }
  return points;
}

function binPoints(
  db: Float32Array,
  first: number,
  last: number,
  width: number,
  points: TracePoints,
): void {
  const lo = Math.max(0, Math.floor(first));
  const hi = Math.min(db.length - 1, Math.ceil(last));
  ensure(points, hi - lo + 1);
  let count = 0;
  for (let i = lo; i <= hi; i++) {
    const value = db[i] ?? Number.NEGATIVE_INFINITY;
    points.xs[count] = ((i - first) / (last - first)) * width;
    points.low[count] = value;
    points.high[count] = value;
    points.line[count] = value;
    count += 1;
  }
  points.count = count;
}

/** Turns decibels into the exponent of their power, as `10 ** (db / 10)` in half the time. */
const DB_TO_NEPER_POWER = Math.LN10 / 10;

function pixelPoints(
  db: Float32Array,
  first: number,
  last: number,
  width: number,
  signalDb: number,
  points: TracePoints,
): void {
  const n = db.length;
  const columns = Math.ceil(width);
  ensure(points, columns);
  for (let x = 0; x < columns; x++) {
    const from = first + ((last - first) * x) / width;
    const to = first + ((last - first) * (x + 1)) / width;
    const lo = Math.max(0, Math.floor(from));
    const hi = Math.min(n - 1, Math.max(lo, Math.ceil(to) - 1));
    let low = Number.POSITIVE_INFINITY;
    let high = Number.NEGATIVE_INFINITY;
    let power = 0;
    for (let i = lo; i <= hi; i++) {
      const value = db[i] ?? Number.NEGATIVE_INFINITY;
      if (value < low) {
        low = value;
      }
      if (value > high) {
        high = value;
      }
      power += Math.exp(value * DB_TO_NEPER_POWER);
    }
    points.xs[x] = x + 0.5;
    points.low[x] = low;
    points.high[x] = high;
    points.line[x] = high >= signalDb ? high : 10 * Math.log10(power / (hi - lo + 1));
  }
  points.count = columns;
}

function levelY(db: number, height: number, dbWindow: DbWindow): number {
  return (1 - traceUnit(db, dbWindow)) * height;
}

function linePath(
  ctx: CanvasRenderingContext2D,
  points: TracePoints,
  height: number,
  dbWindow: DbWindow,
  levels: Float32Array = points.line,
): void {
  ctx.beginPath();
  for (let i = 0; i < points.count; i++) {
    const x = points.xs[i] ?? 0;
    const y = levelY(levels[i] ?? Number.NEGATIVE_INFINITY, height, dbWindow);
    if (i === 0) {
      ctx.moveTo(x, y);
    } else {
      ctx.lineTo(x, y);
    }
  }
}

function bandPath(
  ctx: CanvasRenderingContext2D,
  points: TracePoints,
  height: number,
  dbWindow: DbWindow,
): void {
  linePath(ctx, points, height, dbWindow, points.high);
  for (let i = points.count - 1; i >= 0; i--) {
    const x = points.xs[i] ?? 0;
    ctx.lineTo(x, levelY(points.low[i] ?? Number.NEGATIVE_INFINITY, height, dbWindow));
  }
  ctx.closePath();
}

function backedLabel(ctx: CanvasRenderingContext2D, text: string, x: number, y: number): void {
  const ink = ctx.fillStyle;
  ctx.fillStyle = token("plot-bg");
  ctx.globalAlpha = 0.85;
  ctx.fillRect(x - 2, y - 6, ctx.measureText(text).width + 4, 12);
  ctx.globalAlpha = 1;
  ctx.fillStyle = ink;
  ctx.fillText(text, x, y);
}

function formatOffset(hz: number): string {
  const khz = hz / 1e3;
  const shown = Math.abs(khz) < 1e-9 ? 0 : khz;
  return `${shown > 0 ? "+" : ""}${shown.toFixed(shown === 0 || Math.abs(shown) >= 10 ? 0 : 1)}`;
}

function formatTick(hz: number, visibleHz: number): string {
  const decimals = visibleHz >= 5e6 ? 1 : visibleHz >= 5e5 ? 2 : visibleHz >= 5e4 ? 3 : 4;
  return (hz / 1e6).toFixed(decimals);
}

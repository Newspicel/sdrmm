import { token } from "../lib/tokens";
import {
  CUSTOM_STOPS,
  DEFAULT_COLORMAP,
  LUT_SIZE,
  type Palette,
  paletteLut,
  type Rgb,
} from "./colormap";
import { watchRepaint } from "./drawLoop";
import { watchOnScreen } from "./onScreen";
import {
  advanceRing,
  backingPx,
  fitExtent,
  pixelRatio,
  rowsForHeight,
  seedPlacement,
  zoomOf,
} from "./raster";
import { RowPainter, type RowStyle } from "./rowPainter";
import { timeTicks } from "./timeTicks";

export { COLORMAPS, type Colormap, DEFAULT_COLORMAP, type Palette } from "./colormap";

const HISTORY_ROWS = 1024;
const ROW_MASK = HISTORY_ROWS - 1;
const SHRINK_DELAY = 16;
/** What a frame spends on drawing rows without a GPU before it lets the page go on. */
const ROW_BUDGET_MS = 5;

const VERT = `#version 300 es
in vec2 aPos;
out vec2 vUv;
void main() {
  vUv = vec2((aPos.x + 1.0) * 0.5, (aPos.y + 1.0) * 0.5);
  gl_Position = vec4(aPos, 0.0, 1.0);
}`;

/**
 * Newest row at the top; older rows scroll downward, one history row per layout pixel, the rule
 * `rowsForHeight` computes and explains. The caller clamps `uRows` to the ring size, so the
 * bottom edge never wraps back onto the newest row.
 */
const FRAG = `#version 300 es
precision highp float;
in vec2 vUv;
out vec4 fragColor;
uniform sampler2D uTex;
uniform highp sampler2D uRow;
uniform sampler2D uLut;
uniform int uWrite;
uniform int uBins;
uniform float uRows;
uniform float uViewStart;
uniform float uViewWidth;
uniform float uPerPixel;

const int MAX_TAPS = 32;
const float DB_TO_LOG2 = 0.33219281;
const int ROW_MASK = ${ROW_MASK};
const float INV_HEIGHT = ${1 / HISTORY_ROWS};
const float LUT_SCALE = ${(LUT_SIZE - 1) / LUT_SIZE};
const float LUT_OFFSET = ${0.5 / LUT_SIZE};

float footprint(float tx, int row, vec4 level) {
  float left = tx * float(uBins);
  int first = int(floor(left));
  int last = max(first, int(ceil(left + uPerPixel)) - 1);
  int lo = max(0, first);
  int hi = min(uBins - 1, min(first + MAX_TAPS - 1, last));
  if (lo > hi) {
    return 0.0;
  }
  if (lo == hi) {
    return texelFetch(uTex, ivec2(lo, row), 0).r;
  }
  float scale = level.b * DB_TO_LOG2;
  float peak = 0.0;
  if (scale <= 0.0 || level.g <= 0.0) {
    for (int x = lo; x <= hi; x++) {
      peak = max(peak, texelFetch(uTex, ivec2(x, row), 0).r);
    }
    return peak;
  }
  float power = 0.0;
  for (int x = lo; x <= hi; x++) {
    float v = texelFetch(uTex, ivec2(x, row), 0).r;
    peak = max(peak, v);
    power += exp2(v * scale);
  }
  if (peak >= level.g) {
    return peak;
  }
  return log2(power / float(hi - lo + 1)) / scale;
}

void main() {
  int rowsBack = min(int(floor((1.0 - vUv.y) * uRows)), int(uRows) - 1);
  int row = (uWrite - 1 - rowsBack) & ROW_MASK;
  vec4 level = texelFetch(uRow, ivec2(0, row), 0);
  float tx = uViewStart + vUv.x * uViewWidth + level.r;
  float v = 0.0;
  if (tx >= 0.0 && tx <= 1.0) {
    v = uPerPixel > 1.0
      ? footprint(tx, row, level)
      : texture(uTex, vec2(tx, (float(row) + 0.5) * INV_HEIGHT)).r;
  }
  fragColor = vec4(texture(uLut, vec2(clamp(v, 0.0, 1.0) * LUT_SCALE + LUT_OFFSET, 0.5)).rgb, 1.0);
}`;

export interface RowLevel {
  signal: number;
  spanDb: number;
  at: number;
}

const PLAIN_ROW: RowLevel = { signal: 0, spanDb: 0, at: Number.NaN };
const ROW_FIELDS = 4;
const TICK_GAP_PX = 48;
const TICK_TOP_PX = 8;
const TICK_FONT = '"JetBrains Mono Variable", ui-monospace, Menlo, monospace';

export interface WaterfallView {
  pushRow(bins: Uint8Array, level?: RowLevel): void;
  seed(rows: Uint8Array, count: number, bins: number, levels?: readonly RowLevel[]): void;
  shiftRows(delta: number): void;
  setWindow(start: number, width: number): void;
  setColormap(palette: Palette): void;
  dispose(): void;
}

export type WaterfallStatus = (error: string | null) => void;

const CONTEXT_LOST = "graphics context lost, waiting for it back";

export const GRAPHICS_HELP =
  "The system took the graphics context away. If it does not come back, reload the page. On Linux, start SDRmm with SDRMM_LINUX_GRAPHICS=safe. See Troubleshooting in the documentation.";

export function attachWaterfall(
  canvas: HTMLCanvasElement,
  onStatus: WaterfallStatus = () => {},
): WaterfallView {
  const context = recovering === null ? acquire() : null;
  const plot = new Plot(canvas, onStatus);
  if (withoutGpu) {
    plot.drawAlone();
  } else if (context === null) {
    onStatus(CONTEXT_LOST);
  } else {
    plot.attach(context);
  }
  plots.add(plot);
  requestDraw();
  return plot;
}

interface Uniforms {
  write: WebGLUniformLocation | null;
  bins: WebGLUniformLocation | null;
  rows: WebGLUniformLocation | null;
  viewStart: WebGLUniformLocation | null;
  viewWidth: WebGLUniformLocation | null;
  perPixel: WebGLUniformLocation | null;
}

interface Shared {
  canvas: HTMLCanvasElement;
  gl: WebGL2RenderingContext;
  program: WebGLProgram;
  uniforms: Uniforms;
  vao: WebGLVertexArrayObject | null;
  quad: WebGLBuffer | null;
  shrinkStreak: number;
}

let shared: Shared | null = null;
/** Set once the browser has no WebGL2, or only one that draws on the processor itself. */
let withoutGpu = false;
const plots = new Set<Plot>();
let frame = 0;
let teardown = 0;
let recovering: Shared | null = null;

interface Attachment {
  context: Shared;
  texture: WebGLTexture;
  rowTexture: WebGLTexture;
  lutTexture: WebGLTexture;
}

type PaintMode = "direct" | "full-ring" | "strip" | "blit";

class Plot implements WaterfallView {
  private readonly ctx: CanvasRenderingContext2D | null;
  private readonly unwatch: () => void;
  private live: Attachment | null = null;
  private painter: RowPainter | null = null;
  /** Rows of the ring that hold the current window and colours, counted from the newest. */
  private drawnRows = 0;
  private readonly style: RowStyle = { shift: 0, signal: 0, spanDb: 0 };
  private bins = 0;
  private writeRow = 0;
  private filledRows = 0;
  private readonly rowData = new Float32Array(HISTORY_ROWS * ROW_FIELDS);
  private readonly times = new Float64Array(HISTORY_ROWS).fill(Number.NaN);
  private hasTimes = false;
  private dirtyRowMin = 0;
  private dirtyRowMax = HISTORY_ROWS - 1;
  private rows = 2;
  private windowStart = 0;
  private windowWidth = 1;
  private palette: Palette = DEFAULT_COLORMAP;
  private readonly custom = new Float32Array(CUSTOM_STOPS * 3);
  private readonly lut = new Uint8Array(LUT_SIZE * 4);
  private readonly colors = new Uint32Array(this.lut.buffer);
  private lutDirty = true;
  private ratio = 1;
  private onScreen = false;
  private dirty = true;
  private sizeDirty = true;
  private ring: HTMLCanvasElement | null = null;
  private ringCtx: CanvasRenderingContext2D | null = null;
  private ringUnavailable = false;
  private ringWidth = 0;
  private ringHeight = 0;
  private ringTop = 0;
  private ringValid = false;
  private pendingRows = 0;
  private mode: PaintMode = "direct";
  width = 0;
  height = 0;
  renderHeight = 0;

  constructor(
    private readonly canvas: HTMLCanvasElement,
    private readonly onStatus: WaterfallStatus,
  ) {
    this.ctx = canvas.getContext("2d");
    paletteLut(DEFAULT_COLORMAP, this.lut);
    const unwatch = watchOnScreen(canvas, (visible) => {
      this.onScreen = visible;
      if (visible) {
        this.sizeDirty = true;
        this.invalidate();
      }
    });
    const unrepaint = watchRepaint(canvas, () => {
      this.sizeDirty = true;
      this.invalidate();
    });
    this.unwatch = () => {
      unwatch();
      unrepaint();
    };
  }

  attach(context: Shared): void {
    if (this.live?.context === context) {
      return;
    }
    const gl = context.gl;
    gl.activeTexture(gl.TEXTURE0);
    const texture = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, texture);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);

    gl.activeTexture(gl.TEXTURE1);
    const rowTexture = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, rowTexture);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA32F, 1, HISTORY_ROWS, 0, gl.RGBA, gl.FLOAT, null);

    gl.activeTexture(gl.TEXTURE2);
    const lutTexture = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, lutTexture);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, LUT_SIZE, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, this.lut);
    this.lutDirty = false;

    this.live = { context, texture, rowTexture, lutTexture };
    this.allocate(1024);
    this.onStatus(null);
  }

  /** Draws on the processor from here on. */
  drawAlone(): void {
    if (this.painter !== null) {
      return;
    }
    this.live = null;
    this.painter = new RowPainter();
    this.allocate(1024);
    this.onStatus(null);
  }

  detach(): void {
    this.live = null;
    this.bins = 0;
    this.writeRow = 0;
    this.filledRows = 0;
    this.ringValid = false;
    this.pendingRows = 0;
    this.ctx?.clearRect(0, 0, this.canvas.width, this.canvas.height);
  }

  report(error: string | null): void {
    this.onStatus(error);
  }

  pushRow(bins: Uint8Array, level: RowLevel = PLAIN_ROW): void {
    if (!this.canStore() || bins.length === 0) {
      return;
    }
    if (bins.length !== this.bins) {
      this.allocate(bins.length);
    }
    this.storeRow(this.writeRow, level);
    this.storeLevels(this.writeRow, 1, bins);
    this.writeRow = advanceRing(this.writeRow, HISTORY_ROWS);
    if (this.filledRows < HISTORY_ROWS) {
      this.filledRows += 1;
    }
    if (this.pendingRows < HISTORY_ROWS) {
      this.pendingRows += 1;
    }
    this.invalidate();
  }

  seed(rows: Uint8Array, count: number, bins: number, levels: readonly RowLevel[] = []): void {
    if (!this.canStore() || bins === 0) {
      return;
    }
    const place = seedPlacement(count, HISTORY_ROWS);
    if (place.rows === 0) {
      return;
    }
    this.allocate(bins);
    for (let row = 0; row < place.rows; row++) {
      this.storeRow(row, levels[place.skip + row] ?? PLAIN_ROW);
    }
    this.storeLevels(
      0,
      place.rows,
      rows.subarray(place.skip * bins, (place.skip + place.rows) * bins),
    );
    this.writeRow = place.write;
    this.filledRows = place.rows;
  }

  shiftRows(delta: number): void {
    if (delta === 0) {
      return;
    }
    for (let i = 0; i < HISTORY_ROWS; i++) {
      const at = i * ROW_FIELDS;
      this.rowData[at] = (this.rowData[at] ?? 0) + delta;
    }
    this.markAllRowsDirty();
    this.ringValid = false;
    this.invalidate();
  }

  private canStore(): boolean {
    return this.live !== null || this.painter !== null;
  }

  private storeLevels(row: number, count: number, levels: Uint8Array): void {
    this.painter?.store(row, levels);
    const live = this.live;
    if (live === null) {
      return;
    }
    const gl = live.context.gl;
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, live.texture);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, row, this.bins, count, gl.RED, gl.UNSIGNED_BYTE, levels);
  }

  private storeRow(row: number, level: RowLevel): void {
    const at = row * ROW_FIELDS;
    this.rowData[at] = 0;
    this.rowData[at + 1] = level.signal;
    this.rowData[at + 2] = level.spanDb;
    this.rowData[at + 3] = 0;
    this.times[row] = level.at;
    if (Number.isFinite(level.at)) {
      this.hasTimes = true;
    }
    if (row < this.dirtyRowMin) {
      this.dirtyRowMin = row;
    }
    if (row > this.dirtyRowMax) {
      this.dirtyRowMax = row;
    }
  }

  private markAllRowsDirty(): void {
    this.dirtyRowMin = 0;
    this.dirtyRowMax = HISTORY_ROWS - 1;
  }

  setWindow(start: number, width: number): void {
    if (this.windowStart !== start || this.windowWidth !== width) {
      this.windowStart = start;
      this.windowWidth = width;
      this.ringValid = false;
      this.invalidate();
    }
  }

  setColormap(palette: Palette): void {
    if (typeof palette === "string") {
      if (this.palette === palette) {
        return;
      }
      this.palette = palette;
      paletteLut(palette, this.lut);
    } else {
      const changed = typeof this.palette === "string" || this.storeCustom(palette);
      if (!changed) {
        return;
      }
      this.palette = palette;
      paletteLut(palette, this.lut);
    }
    this.lutDirty = true;
    this.ringValid = false;
    this.invalidate();
  }

  private storeCustom(stops: readonly Rgb[]): boolean {
    let changed = false;
    for (let i = 0; i < CUSTOM_STOPS; i++) {
      const stop = stops[i];
      if (stop === undefined) {
        break;
      }
      const at = i * 3;
      for (let c = 0; c < 3; c++) {
        const value = Math.fround(stop[c] ?? 0);
        if (this.custom[at + c] !== value) {
          this.custom[at + c] = value;
          changed = true;
        }
      }
    }
    return changed;
  }

  dispose(): void {
    this.unwatch();
    plots.delete(this);
    const live = this.live;
    if (live !== null) {
      live.context.gl.deleteTexture(live.texture);
      live.context.gl.deleteTexture(live.rowTexture);
      live.context.gl.deleteTexture(live.lutTexture);
      this.live = null;
    }
    this.painter = null;
    this.ring = null;
    this.ringCtx = null;
    this.ringWidth = 0;
    this.ringHeight = 0;
    this.ringValid = false;
    if (plots.size === 0) {
      cancelAnimationFrame(frame);
      frame = 0;
      recovering = null;
      release();
    }
  }

  invalidate(): void {
    this.dirty = true;
    if (this.onScreen) {
      requestDraw();
    }
  }

  private ensureRing(
    w: number,
    rows: number,
    sharedCanvas: HTMLCanvasElement | null,
  ): CanvasRenderingContext2D | null {
    if (this.ringUnavailable) {
      return null;
    }
    if (this.ring === null) {
      const canvas = document.createElement("canvas");
      if (canvas === sharedCanvas) {
        this.ringUnavailable = true;
        return null;
      }
      const ctx = canvas.getContext("2d", {
        alpha: false,
        willReadFrequently: this.painter !== null,
      });
      if (ctx === null || typeof ctx.drawImage !== "function") {
        this.ringUnavailable = true;
        return null;
      }
      this.ring = canvas;
      this.ringCtx = ctx;
    }
    if (this.ringWidth !== w || this.ringHeight !== rows) {
      this.ring.width = w;
      this.ring.height = rows;
      this.ringWidth = w;
      this.ringHeight = rows;
      this.ringTop = 0;
      this.ringValid = false;
    }
    return this.ringCtx;
  }

  /// Sizes the backing store to the layout. False while there is nothing on screen to paint.
  private fit(): boolean {
    if (!(this.dirty && this.onScreen)) {
      return false;
    }
    if (this.sizeDirty) {
      const cssWidth = this.canvas.clientWidth;
      const cssHeight = this.canvas.clientHeight;
      if (cssWidth === 0 || cssHeight === 0) {
        return false;
      }
      const rect = this.canvas.getBoundingClientRect();
      const ratio = pixelRatio(window.devicePixelRatio, zoomOf(rect.width, cssWidth));
      const w = backingPx(cssWidth, ratio);
      const h = backingPx(cssHeight, ratio);
      if (w === 0 || h === 0) {
        return false;
      }
      if (this.canvas.width !== w || this.canvas.height !== h) {
        this.canvas.width = w;
        this.canvas.height = h;
      }
      this.ratio = ratio;
      this.width = w;
      this.height = h;
      this.rows = rowsForHeight(h, ratio, HISTORY_ROWS);
      this.sizeDirty = false;
    }
    return this.width > 0 && this.height > 0;
  }

  /// Reports whether this plot has something new to paint, and how.
  measure(sharedCanvas: HTMLCanvasElement): boolean {
    if (!this.fit()) {
      return false;
    }
    const renderH = Math.min(this.height, this.rows);
    const ringCtx =
      renderH === this.rows ? this.ensureRing(this.width, this.rows, sharedCanvas) : null;
    if (ringCtx !== null && this.ringValid) {
      if (this.pendingRows === 0) {
        this.mode = "blit";
        this.renderHeight = 0;
      } else if (this.pendingRows < this.rows) {
        this.mode = "strip";
        this.renderHeight = this.pendingRows;
      } else {
        this.mode = "full-ring";
        this.renderHeight = this.rows;
      }
    } else if (ringCtx !== null) {
      this.mode = "full-ring";
      this.renderHeight = this.rows;
    } else {
      this.mode = "direct";
      this.renderHeight = renderH;
    }
    return true;
  }

  private renderGl(live: Attachment, w: number, viewportH: number, rowCount: number): void {
    const { gl, uniforms } = live.context;
    gl.viewport(0, 0, w, viewportH);

    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, live.rowTexture);
    if (this.dirtyRowMin <= this.dirtyRowMax) {
      const start = this.dirtyRowMin;
      const count = this.dirtyRowMax - start + 1;
      const data =
        start === 0 && count === HISTORY_ROWS
          ? this.rowData
          : this.rowData.subarray(start * ROW_FIELDS, (start + count) * ROW_FIELDS);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, start, 1, count, gl.RGBA, gl.FLOAT, data);
      this.dirtyRowMin = HISTORY_ROWS;
      this.dirtyRowMax = -1;
    }

    gl.activeTexture(gl.TEXTURE2);
    gl.bindTexture(gl.TEXTURE_2D, live.lutTexture);
    if (this.lutDirty) {
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, LUT_SIZE, 1, gl.RGBA, gl.UNSIGNED_BYTE, this.lut);
      this.lutDirty = false;
    }

    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, live.texture);
    gl.uniform1i(uniforms.write, this.writeRow);
    gl.uniform1i(uniforms.bins, this.bins);
    gl.uniform1f(uniforms.rows, rowCount);
    gl.uniform1f(uniforms.viewStart, this.windowStart);
    gl.uniform1f(uniforms.viewWidth, this.windowWidth);
    gl.uniform1f(uniforms.perPixel, (this.windowWidth * this.bins) / Math.max(w, 1));
    gl.drawArrays(gl.TRIANGLES, 0, 6);
  }

  private blitRing(): void {
    const ctx = this.ctx;
    const ring = this.ring;
    if (ctx === null || ring === null) {
      return;
    }
    const w = this.width;
    const h = this.height;
    const rows = this.rows;
    ctx.imageSmoothingEnabled = false;
    if (this.ringTop === 0) {
      ctx.drawImage(ring, 0, 0, w, rows, 0, 0, w, h);
      return;
    }
    const first = rows - this.ringTop;
    const splitY = Math.round((first * h) / rows);
    ctx.drawImage(ring, 0, this.ringTop, w, first, 0, 0, w, splitY);
    ctx.drawImage(ring, 0, 0, w, this.ringTop, 0, splitY, w, h - splitY);
  }

  paint(): void {
    const w = this.width;
    const h = this.height;
    const live = this.live;
    if (live === null) {
      return;
    }
    const buffer = live.context.canvas;
    if (this.mode === "blit") {
      this.blitRing();
    } else if (this.mode === "strip" && this.ringCtx !== null) {
      const stripH = this.renderHeight;
      this.renderGl(live, w, stripH, stripH);
      const newTop = (this.ringTop - stripH + this.rows) % this.rows;
      const first = Math.min(stripH, this.rows - newTop);
      const srcY = buffer.height - stripH;
      this.ringCtx.drawImage(buffer, 0, srcY, w, first, 0, newTop, w, first);
      if (first < stripH) {
        this.ringCtx.drawImage(buffer, 0, srcY + first, w, stripH - first, 0, 0, w, stripH - first);
      }
      this.ringTop = newTop;
      this.pendingRows = 0;
      this.blitRing();
    } else if (this.mode === "full-ring" && this.ringCtx !== null) {
      const rows = this.rows;
      this.renderGl(live, w, rows, rows);
      this.ringCtx.drawImage(buffer, 0, buffer.height - rows, w, rows, 0, 0, w, rows);
      this.ringTop = 0;
      this.ringValid = true;
      this.pendingRows = 0;
      this.blitRing();
    } else {
      const renderH = this.renderHeight;
      this.renderGl(live, w, renderH, this.rows);
      this.pendingRows = 0;
      if (this.ctx !== null) {
        this.ctx.imageSmoothingEnabled = false;
        this.ctx.drawImage(buffer, 0, buffer.height - renderH, w, renderH, 0, 0, w, h);
      }
    }
    this.drawTimeTicks(w, h);
    this.dirty = false;
  }

  /** Paints the new rows, then old ones a window or colour change left stale, until `until`. */
  paintAlone(until: number): void {
    const painter = this.painter;
    if (painter === null || !this.fit()) {
      return;
    }
    const ctx = this.ensureRing(this.width, this.rows, null);
    if (ctx === null) {
      return;
    }
    if (!this.ringValid) {
      this.drawnRows = 0;
      this.pendingRows = 0;
      this.ringValid = true;
    }
    const fresh = Math.min(this.pendingRows, this.rows);
    this.ringTop = (this.ringTop - fresh + this.rows) % this.rows;
    this.drawnRows = Math.min(this.rows, this.drawnRows + fresh);
    this.pendingRows = 0;
    const run = {
      history: HISTORY_ROWS,
      writeRow: this.writeRow,
      rows: this.rows,
      top: this.ringTop,
    };
    const view = { start: this.windowStart, width: this.windowWidth };
    const paint = (from: number, to: number, limit: number): number =>
      painter.paint(ctx, run, from, to, this.styleOf, view, this.colors, limit);
    paint(0, fresh, Number.POSITIVE_INFINITY);
    if (this.drawnRows < this.rows) {
      this.drawnRows = paint(this.drawnRows, this.rows, until);
    }
    this.blitRing();
    this.drawTimeTicks(this.width, this.height);
    this.dirty = this.drawnRows < this.rows;
    if (this.dirty) {
      requestDraw();
    }
  }

  private readonly styleOf = (row: number): RowStyle => {
    const at = row * ROW_FIELDS;
    this.style.shift = this.rowData[at] ?? 0;
    this.style.signal = this.rowData[at + 1] ?? 0;
    this.style.spanDb = this.rowData[at + 2] ?? 0;
    return this.style;
  };

  private drawTimeTicks(w: number, h: number): void {
    const ctx = this.ctx;
    if (ctx === null || !this.hasTimes || this.filledRows < 2) {
      return;
    }
    const newest = this.writeRow - 1;
    const times = this.times;
    const timeAt = (back: number): number => times[(newest - back) & ROW_MASK] ?? Number.NaN;
    const ratio = this.ratio;
    const ticks = timeTicks(
      timeAt,
      this.rows,
      h,
      TICK_GAP_PX * ratio,
      TICK_TOP_PX * ratio,
      this.filledRows,
    );
    if (ticks.length === 0) {
      return;
    }
    ctx.font = `${10 * ratio}px ${TICK_FONT}`;
    ctx.textAlign = "right";
    ctx.textBaseline = "middle";
    ctx.fillStyle = token("waterfall-ink");
    ctx.globalAlpha = 0.8;
    for (const tick of ticks) {
      ctx.fillRect(w - 3 * ratio, tick.y, 3 * ratio, ratio);
      ctx.fillText(tick.label, w - 5 * ratio, tick.y);
    }
    ctx.globalAlpha = 1;
  }

  private allocate(bins: number): void {
    if (!this.canStore()) {
      return;
    }
    this.bins = Math.max(1, bins);
    this.writeRow = 0;
    this.filledRows = 0;
    this.rowData.fill(0);
    this.times.fill(Number.NaN);
    this.hasTimes = false;
    this.ringValid = false;
    this.pendingRows = 0;
    this.markAllRowsDirty();
    this.invalidate();
    this.painter?.allocate(this.bins, HISTORY_ROWS);
    const live = this.live;
    if (live === null) {
      return;
    }
    const gl = live.context.gl;
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, live.texture);
    gl.texImage2D(
      gl.TEXTURE_2D,
      0,
      gl.R8,
      this.bins,
      HISTORY_ROWS,
      0,
      gl.RED,
      gl.UNSIGNED_BYTE,
      null,
    );
  }
}

const pending: Plot[] = [];

function requestDraw(): void {
  if (frame === 0 && plots.size > 0) {
    frame = requestAnimationFrame(draw);
  }
}

function draw(): void {
  frame = 0;
  if (withoutGpu) {
    const until = performance.now() + ROW_BUDGET_MS;
    for (const plot of plots) {
      plot.paintAlone(until);
    }
    return;
  }
  const context = shared;
  if (context === null) {
    return;
  }
  pending.length = 0;
  let width = 0;
  let height = 0;
  for (const plot of plots) {
    plot.attach(context);
    if (plot.measure(context.canvas)) {
      pending.push(plot);
      if (plot.renderHeight > 0) {
        width = Math.max(width, plot.width);
        height = Math.max(height, plot.renderHeight);
      }
    }
  }
  if (pending.length === 0) {
    return;
  }
  if (height > 0) {
    const needGrow = width > context.canvas.width || height > context.canvas.height;
    const canShrink = width * 2 <= context.canvas.width || height * 2 <= context.canvas.height;
    if (needGrow) {
      context.canvas.width = Math.max(context.canvas.width, width);
      context.canvas.height = Math.max(context.canvas.height, height);
      context.shrinkStreak = 0;
    } else if (canShrink) {
      context.shrinkStreak += 1;
      if (context.shrinkStreak >= SHRINK_DELAY) {
        context.canvas.width = fitExtent(context.canvas.width, width);
        context.canvas.height = fitExtent(context.canvas.height, height);
        context.shrinkStreak = 0;
      }
    } else {
      context.shrinkStreak = 0;
    }
    context.gl.useProgram(context.program);
    context.gl.bindVertexArray(context.vao);
  }
  for (const plot of pending) {
    plot.paint();
  }
  pending.length = 0;
}

function acquire(): Shared | null {
  window.clearTimeout(teardown);
  teardown = 0;
  if (shared === null && !withoutGpu) {
    shared = create();
    withoutGpu = shared === null;
  }
  return shared;
}

function release(): void {
  if (teardown !== 0 || shared === null) {
    return;
  }
  teardown = window.setTimeout(() => {
    teardown = 0;
    const context = shared;
    if (context === null || plots.size > 0) {
      return;
    }
    shared = null;
    context.gl.deleteProgram(context.program);
    context.gl.deleteVertexArray(context.vao);
    context.gl.deleteBuffer(context.quad);
    context.gl.getExtension("WEBGL_lose_context")?.loseContext();
  }, 0);
}

/** Whether the driver draws on the processor. Browsers may hide its name, so this only adds to
 * what they say themselves. */
function drawsOnProcessor(gl: WebGL2RenderingContext): boolean {
  const info = gl.getExtension("WEBGL_debug_renderer_info");
  const name: unknown = gl.getParameter(info?.UNMASKED_RENDERER_WEBGL ?? gl.RENDERER);
  return (
    typeof name === "string" && /swiftshader|llvmpipe|softpipe|software|basic render/i.test(name)
  );
}

/** The one context every waterfall draws with, or null where the processor draws faster alone. */
function create(): Shared | null {
  const canvas = document.createElement("canvas");
  const gl = canvas.getContext("webgl2", {
    alpha: false,
    antialias: false,
    depth: false,
    stencil: false,
    failIfMajorPerformanceCaveat: true,
  });
  if (!gl) {
    return null;
  }
  const refuse = (): null => {
    gl.getExtension("WEBGL_lose_context")?.loseContext();
    return null;
  };
  if (drawsOnProcessor(gl)) {
    return refuse();
  }
  let context: Shared;
  try {
    context = build(canvas, gl);
  } catch (error) {
    console.error("waterfall draws without the GPU", error);
    return refuse();
  }
  canvas.addEventListener("webglcontextlost", onContextLost);
  canvas.addEventListener("webglcontextrestored", onContextRestored);
  return context;
}

function build(canvas: HTMLCanvasElement, gl: WebGL2RenderingContext): Shared {
  const program = createProgram(gl, VERT, FRAG);
  const quad = createFullScreenQuad(gl, program);
  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
  gl.useProgram(program);
  gl.uniform1i(gl.getUniformLocation(program, "uTex"), 0);
  gl.uniform1i(gl.getUniformLocation(program, "uRow"), 1);
  gl.uniform1i(gl.getUniformLocation(program, "uLut"), 2);
  return {
    canvas,
    gl,
    program,
    vao: quad.vao,
    quad: quad.buffer,
    shrinkStreak: 0,
    uniforms: {
      write: gl.getUniformLocation(program, "uWrite"),
      bins: gl.getUniformLocation(program, "uBins"),
      rows: gl.getUniformLocation(program, "uRows"),
      viewStart: gl.getUniformLocation(program, "uViewStart"),
      viewWidth: gl.getUniformLocation(program, "uViewWidth"),
      perPixel: gl.getUniformLocation(program, "uPerPixel"),
    },
  };
}

function onContextLost(event: Event): void {
  const context = shared;
  if (context === null || event.target !== context.canvas) {
    return;
  }
  event.preventDefault();
  shared = null;
  recovering = context;
  for (const plot of plots) {
    plot.detach();
    plot.report(CONTEXT_LOST);
  }
}

function onContextRestored(event: Event): void {
  const context = recovering;
  if (context === null || event.target !== context.canvas) {
    return;
  }
  recovering = null;
  try {
    shared = build(context.canvas, context.gl);
    requestDraw();
  } catch (error) {
    console.error("waterfall draws without the GPU", error);
    withoutGpu = true;
    for (const plot of plots) {
      plot.drawAlone();
    }
  }
}

function createFullScreenQuad(
  gl: WebGL2RenderingContext,
  program: WebGLProgram,
): { vao: WebGLVertexArrayObject | null; buffer: WebGLBuffer | null } {
  const vao = gl.createVertexArray();
  gl.bindVertexArray(vao);
  const buffer = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
  const verts = new Float32Array([-1, -1, 1, -1, -1, 1, -1, 1, 1, -1, 1, 1]);
  gl.bufferData(gl.ARRAY_BUFFER, verts, gl.STATIC_DRAW);
  const loc = gl.getAttribLocation(program, "aPos");
  gl.enableVertexAttribArray(loc);
  gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
  return { vao, buffer };
}

function createProgram(gl: WebGL2RenderingContext, vert: string, frag: string): WebGLProgram {
  const program = gl.createProgram();
  gl.attachShader(program, compileShader(gl, gl.VERTEX_SHADER, vert));
  gl.attachShader(program, compileShader(gl, gl.FRAGMENT_SHADER, frag));
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    const log = gl.getProgramInfoLog(program) ?? "unknown link error";
    throw new Error(`waterfall program link failed: ${log}`);
  }
  return program;
}

function compileShader(gl: WebGL2RenderingContext, type: number, source: string): WebGLShader {
  const shader = gl.createShader(type);
  if (!shader) {
    throw new Error("failed to create shader");
  }
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    const log = gl.getShaderInfoLog(shader) ?? "unknown compile error";
    throw new Error(`shader compile failed: ${log}`);
  }
  return shader;
}

/** A stretch of the band the waterfall shows, both in shares of the whole. */
export interface RowView {
  start: number;
  width: number;
}

/** How one row is drawn, as the shader reads it: moved sideways, its signal level and its span. */
export interface RowStyle {
  shift: number;
  signal: number;
  spanDb: number;
}

/** Bins one pixel covers at most, the shader's own cap. */
const MAX_TAPS = 32;
const DB_TO_LOG2 = 0.33219281;
const LEVELS = 256;
/** Rows coloured between two looks at the clock. */
const CHUNK_ROWS = 8;

/** The power of each of the 256 levels a bin can hold, kept until a row's span differs. */
export class PowerTable {
  private readonly power = new Float64Array(LEVELS);
  private scale = 0;

  of(spanDb: number): Float64Array {
    const scale = spanDb * DB_TO_LOG2;
    if (scale !== this.scale) {
      this.scale = scale;
      for (let level = 0; level < LEVELS; level++) {
        this.power[level] = 2 ** ((level / (LEVELS - 1)) * scale);
      }
    }
    return this.power;
  }
}

/** The level a pixel over the bins `lo` to `hi` shows: their peak if it is a signal, else their mean power. */
function footprint(
  bins: Uint8Array,
  lo: number,
  hi: number,
  signal: number,
  scale: number,
  power: Float64Array | null,
): number {
  let peak = 0;
  let sum = 0;
  for (let at = lo; at <= hi; at++) {
    const level = bins[at] ?? 0;
    if (level > peak) {
      peak = level;
    }
    if (power !== null) {
      sum += power[level] ?? 0;
    }
  }
  if (power === null || lo === hi || peak >= signal) {
    return peak;
  }
  return (Math.log2(sum / (hi - lo + 1)) / scale) * (LEVELS - 1);
}

/** Colours one waterfall row into `out` from `at`, pixel for pixel what the shader draws. */
export function paintRow(
  out: Uint32Array,
  at: number,
  width: number,
  bins: Uint8Array,
  style: RowStyle,
  view: RowView,
  lut: Uint32Array,
  table: PowerTable,
): void {
  const count = bins.length;
  const perPixel = (view.width * count) / Math.max(width, 1);
  const scale = style.spanDb * DB_TO_LOG2;
  const power = scale > 0 && style.signal > 0 ? table.of(style.spanDb) : null;
  const signal = style.signal * (LEVELS - 1);
  for (let x = 0; x < width; x++) {
    const share = view.start + ((x + 0.5) / width) * view.width + style.shift;
    let level = 0;
    if (share >= 0 && share <= 1) {
      const left = share * count;
      if (perPixel > 1) {
        const first = Math.floor(left);
        const last = Math.max(first, Math.ceil(left + perPixel) - 1);
        const hi = Math.min(count - 1, first + MAX_TAPS - 1, last);
        level = first > hi ? 0 : footprint(bins, first, hi, signal, scale, power);
      } else {
        const middle = left - 0.5;
        const lo = Math.floor(middle);
        const from = bins[Math.max(0, lo)] ?? 0;
        const to = bins[Math.min(count - 1, lo + 1)] ?? 0;
        level = from + (to - from) * (middle - lo);
      }
    }
    out[at + x] = lut[Math.min(LEVELS - 1, Math.max(0, Math.round(level)))] ?? 0;
  }
}

/** Where rows of the history land in the canvas that holds the drawn ones. */
export interface RowRun {
  /** History rows, and the one the next push writes. */
  history: number;
  writeRow: number;
  /** Drawn rows, and the one that holds the newest. */
  rows: number;
  top: number;
}

/**
 * Draws the waterfall without a GPU. It keeps the levels the shader would read from a texture and
 * draws them a few rows at a time, so a zoom fills in over some frames instead of holding one up.
 */
export class RowPainter {
  private bins = 0;
  private levels = new Uint8Array(0);
  private image: ImageData | null = null;
  private pixels = new Uint32Array(0);
  private readonly table = new PowerTable();

  allocate(bins: number, history: number): void {
    this.bins = bins;
    this.levels = new Uint8Array(bins * history);
  }

  store(row: number, levels: Uint8Array): void {
    this.levels.set(levels, row * this.bins);
  }

  /** Draws the rows `from` back from the newest up to `to`, until `until`. Says how far it got. */
  paint(
    ctx: CanvasRenderingContext2D,
    run: RowRun,
    from: number,
    to: number,
    styleOf: (row: number) => RowStyle,
    view: RowView,
    lut: Uint32Array,
    until: number,
  ): number {
    const width = ctx.canvas.width;
    const image = this.imageFor(ctx, width);
    let back = from;
    while (back < to) {
      const target = (run.top + back) % run.rows;
      const count = Math.min(CHUNK_ROWS, to - back, run.rows - target);
      for (let i = 0; i < count; i++) {
        const row = (run.writeRow - 1 - back - i + 2 * run.history) % run.history;
        const bins = this.levels.subarray(row * this.bins, (row + 1) * this.bins);
        paintRow(this.pixels, i * width, width, bins, styleOf(row), view, lut, this.table);
      }
      ctx.putImageData(image, 0, target, 0, 0, width, count);
      back += count;
      if (performance.now() >= until) {
        break;
      }
    }
    return back;
  }

  private imageFor(ctx: CanvasRenderingContext2D, width: number): ImageData {
    if (this.image === null || this.image.width !== width) {
      this.image = ctx.createImageData(width, CHUNK_ROWS);
      this.pixels = new Uint32Array(this.image.data.buffer);
    }
    return this.image;
  }
}

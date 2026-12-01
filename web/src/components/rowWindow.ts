/** Height a row gets until it has been drawn and measured. */
export const ROW_ESTIMATE_PX = 24;

/** Rows drawn beyond each edge of the viewport, so a fast scroll never shows a blank. */
export const OVERSCAN_PX = 480;

/** What of the table body shows: `top` is the scroll position in body pixels. */
export interface Viewport {
  top: number;
  height: number;
}

export interface Range {
  start: number;
  end: number;
}

export function sameRange(a: Range, b: Range): boolean {
  return a.start === b.start && a.end === b.end;
}

/** A row's key and how far its top sits below the viewport's top. */
export interface Anchor {
  key: string;
  delta: number;
}

export type Slot = { kind: "gap"; key: string; px: number } | { kind: "row"; index: number };

/** `offsets[i]` is where row `i` starts in the body; the last entry is the body's height. */
export function rowOffsets(
  keys: readonly string[],
  heights: ReadonlyMap<string, number>,
  estimate: number,
): Float64Array {
  const offsets = new Float64Array(keys.length + 1);
  for (let i = 0; i < keys.length; i++) {
    offsets[i + 1] = (offsets[i] ?? 0) + (heights.get(keys[i] ?? "") ?? estimate);
  }
  return offsets;
}

function rowCount(offsets: Float64Array): number {
  return offsets.length - 1;
}

/** The row under body position `y`, clamped to the rows there are. */
export function rowAt(offsets: Float64Array, y: number): number {
  let low = 0;
  let high = rowCount(offsets) - 1;
  while (low < high) {
    const mid = (low + high + 1) >> 1;
    if ((offsets[mid] ?? 0) <= y) {
      low = mid;
    } else {
      high = mid - 1;
    }
  }
  return Math.max(0, low);
}

export function windowRange(offsets: Float64Array, view: Viewport, overscan: number): Range {
  const count = rowCount(offsets);
  if (count === 0) {
    return { start: 0, end: 0 };
  }
  return {
    start: rowAt(offsets, view.top - overscan),
    end: rowAt(offsets, view.top + view.height + overscan) + 1,
  };
}

function gap(offsets: Float64Array, from: number, to: number): Slot | null {
  const px = (offsets[to] ?? 0) - (offsets[from] ?? 0);
  return to > from ? { kind: "gap", key: `gap:${from}`, px } : null;
}

/**
 * The rows to draw and the gaps that stand in for the rest. `kept` is drawn even outside the
 * range, so an opened row keeps its state (a playing clip) while it scrolls away.
 */
export function windowSlots(offsets: Float64Array, range: Range, kept: number | null): Slot[] {
  const count = rowCount(offsets);
  const start = Math.min(range.start, count);
  const end = Math.min(Math.max(range.end, start), count);
  const drawn: number[] = [];
  if (kept !== null && kept >= 0 && kept < start) {
    drawn.push(kept);
  }
  for (let index = start; index < end; index++) {
    drawn.push(index);
  }
  if (kept !== null && kept >= end && kept < count) {
    drawn.push(kept);
  }
  const slots: Slot[] = [];
  let next = 0;
  for (const index of drawn) {
    const before = gap(offsets, next, index);
    if (before !== null) {
      slots.push(before);
    }
    slots.push({ kind: "row", index });
    next = index + 1;
  }
  const after = gap(offsets, next, rowCount(offsets));
  if (after !== null) {
    slots.push(after);
  }
  return slots;
}

function shows(offsets: Float64Array, index: number, view: Viewport): boolean {
  return (offsets[index + 1] ?? 0) > view.top && (offsets[index] ?? 0) < view.top + view.height;
}

/**
 * The row that must not move when rows land, measure or reorder: the opened row while it shows,
 * else the top row once the reader has scrolled. At the very top nothing holds, so new rows show.
 */
export function pickAnchor(
  keys: readonly string[],
  offsets: Float64Array,
  view: Viewport,
  pinned: string | null,
): Anchor | null {
  const opened = pinned === null ? -1 : keys.indexOf(pinned);
  if (opened >= 0 && shows(offsets, opened, view)) {
    return { key: pinned ?? "", delta: (offsets[opened] ?? 0) - view.top };
  }
  if (view.top <= 0 || keys.length === 0) {
    return null;
  }
  const top = rowAt(offsets, view.top);
  return { key: keys[top] ?? "", delta: (offsets[top] ?? 0) - view.top };
}

/** The scroll position that puts the anchor back where it was, or null when it is gone. */
export function anchoredTop(
  anchor: Anchor | null,
  keys: readonly string[],
  offsets: Float64Array,
): number | null {
  if (anchor === null) {
    return null;
  }
  const index = keys.indexOf(anchor.key);
  return index < 0 ? null : (offsets[index] ?? 0) - anchor.delta;
}

function differs(known: ReadonlyMap<string, number>, drawn: ReadonlyMap<string, number>): boolean {
  for (const [key, px] of drawn) {
    const old = known.get(key);
    if (old === undefined || Math.abs(old - px) > 0.5) {
      return true;
    }
  }
  return false;
}

/**
 * `known` with the drawn heights folded in, or `known` itself when nothing moved. Keys no longer
 * listed are dropped once they outnumber the live ones, so the map cannot grow without bound.
 */
export function mergeHeights(
  known: ReadonlyMap<string, number>,
  drawn: ReadonlyMap<string, number>,
  keys: readonly string[],
): ReadonlyMap<string, number> {
  if (!differs(known, drawn)) {
    return known;
  }
  const merged = new Map(known);
  for (const [key, px] of drawn) {
    merged.set(key, px);
  }
  if (merged.size <= keys.length * 2) {
    return merged;
  }
  const live = new Map<string, number>();
  for (const key of keys) {
    const px = merged.get(key);
    if (px !== undefined) {
      live.set(key, px);
    }
  }
  return live;
}

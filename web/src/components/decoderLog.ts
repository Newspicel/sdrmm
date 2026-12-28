import { decoderLogExportUrl } from "../lib/api";
import { DECODER_LOG_ROWS } from "../lib/limits";
import type {
  Callsign,
  DecodedRecord,
  DecoderLogEntry,
  DecoderLogFilter,
  EventAudio,
  Field,
  Presentation,
} from "../lib/types";
import type { DownloadChoice } from "./DownloadMenu";

export const LIMIT_OPTIONS = [100, 500, 2000, DECODER_LOG_ROWS];

export const LIVE_ROW_CAP = 200;

export interface LogFilter {
  q: string;
  limit: number;
}

export const DEFAULT_LOG_FILTER: LogFilter = { q: "", limit: 500 };

/** The names an operator gave nodes, by node id. */
export type NodeNames = ReadonlyMap<string, string>;

export const NO_NAMES: NodeNames = new Map();

/** Named nodes as entries, so a workspace pick compares by value. */
export function nodeNames(graph: {
  nodes: readonly { id: string; label?: string | null }[];
}): [string, string][] {
  const named: [string, string][] = [];
  for (const node of graph.nodes) {
    const label = node.label?.trim();
    if (label) {
      named.push([node.id, label]);
    }
  }
  return named;
}

/** The decoded station, else the name of the node that heard it. */
export function stationOf(
  row: Pick<LogRow, "station" | "source">,
  names: NodeNames,
): string | null {
  return row.station ?? names.get(row.source) ?? null;
}

export interface LogRow {
  key: string;
  at: string;
  kind: string;
  station: string | null;
  callsign: Callsign | null;
  summary: string;
  freqHz: number;
  source: string;
  live: boolean;
  /** How many times in a row the same line arrived from this node. */
  repeats: number;
  /** Whether the line holds no time of its own, so a repeat of it folds into the row above. */
  ambient: boolean;
  fields: readonly Field[];
  clip: EventAudio | null;
}

/**
 * Five minutes: a line repeating what the one above it said folds into it for this long, so a
 * site announcing itself twice a second keeps one row.
 */
export const REPEAT_WINDOW_MS = 300_000;

export const LOG_COLUMNS = [
  { key: "at", label: "Time", width: 84 },
  { key: "kind", label: "Kind", width: 96 },
  { key: "freq", label: "Frequency", width: 116 },
  { key: "station", label: "Station", width: 152 },
  { key: "summary", label: "Summary", width: 180 },
] as const;

export type LogColumnKey = (typeof LOG_COLUMNS)[number]["key"];

export const FLEX_COLUMN: LogColumnKey = "summary";

export type ColumnWidths = Record<LogColumnKey, number>;

export const MIN_COLUMN_WIDTH = 56;

export const MAX_COLUMN_WIDTH = 720;

export const COLUMN_STEP = 8;

const COLUMN_KEY = "sdrmm.decoderLog.columns";

export function defaultColumnWidths(): ColumnWidths {
  const widths = {} as ColumnWidths;
  for (const column of LOG_COLUMNS) {
    widths[column.key] = column.width;
  }
  return widths;
}

export function clampColumnWidth(px: number): number {
  if (!Number.isFinite(px)) {
    return MIN_COLUMN_WIDTH;
  }
  return Math.round(Math.min(MAX_COLUMN_WIDTH, Math.max(MIN_COLUMN_WIDTH, px)));
}

export function resizeColumn(widths: ColumnWidths, key: LogColumnKey, px: number): ColumnWidths {
  return { ...widths, [key]: clampColumnWidth(px) };
}

export function totalColumnWidth(widths: ColumnWidths): number {
  return LOG_COLUMNS.reduce((sum, column) => sum + widths[column.key], 0);
}

function storage(): Storage | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

export function readColumnWidths(): ColumnWidths {
  const widths = defaultColumnWidths();
  let stored: unknown;
  try {
    const raw = storage()?.getItem(COLUMN_KEY);
    stored = raw === null || raw === undefined ? null : JSON.parse(raw);
  } catch {
    return widths;
  }
  if (stored === null || typeof stored !== "object") {
    return widths;
  }
  const record = stored as Record<string, unknown>;
  for (const column of LOG_COLUMNS) {
    const value = record[column.key];
    if (column.key !== FLEX_COLUMN && typeof value === "number" && Number.isFinite(value)) {
      widths[column.key] = clampColumnWidth(value);
    }
  }
  return widths;
}

export function writeColumnWidths(widths: ColumnWidths): void {
  try {
    storage()?.setItem(COLUMN_KEY, JSON.stringify(widths));
  } catch {}
}

export interface WireScope {
  sink: string;
  wired: boolean;
}

export function toQuery(filter: LogFilter, wires: WireScope): DecoderLogFilter {
  const query: DecoderLogFilter = {
    limit: filter.limit,
    sink: wires.sink,
  };
  const q = filter.q.trim();
  if (q !== "") {
    query.q = q;
  }
  return query;
}

export function isFiltered(filter: LogFilter): boolean {
  return filter.q.trim() !== "";
}

const NO_VIEW: Presentation = { summary: "" };

export function matchesFilter(
  record: DecodedRecord,
  filter: LogFilter,
  names: NodeNames = NO_NAMES,
): boolean {
  const q = filter.q.trim().toLowerCase();
  if (q === "") {
    return true;
  }
  const view = record.view ?? NO_VIEW;
  return (
    view.summary.toLowerCase().includes(q) ||
    (view.entity != null && view.entity.toLowerCase().includes(q)) ||
    (view.text != null && view.text.toLowerCase().includes(q)) ||
    (view.entity == null &&
      (names
        .get(record.origin?.node ?? "")
        ?.toLowerCase()
        .includes(q) ??
        false))
  );
}

export function collectLive(
  records: readonly DecodedRecord[],
  filter: LogFilter,
  clearedAt: number,
  cap = LIVE_ROW_CAP,
  names: NodeNames = NO_NAMES,
): DecodedRecord[] {
  const kept = records.filter(
    (record) => timeMs(record.at) > clearedAt && matchesFilter(record, filter, names),
  );
  kept.sort((a, b) => timeMs(b.at) - timeMs(a.at));
  return kept.length > cap ? kept.slice(0, cap) : kept;
}

const STORED_ROWS = new WeakMap<DecoderLogEntry, LogRow>();
const LIVE_ROWS = new WeakMap<DecodedRecord, LogRow>();

/** One row object per entry or record, so an unchanged row skips its redraw. */
function cachedRow<T extends object>(
  cache: WeakMap<T, LogRow>,
  source: T,
  make: (source: T) => LogRow,
): LogRow {
  const known = cache.get(source);
  if (known !== undefined) {
    return known;
  }
  const row = make(source);
  cache.set(source, row);
  return row;
}

export function buildRows(
  entries: readonly DecoderLogEntry[],
  live: readonly DecodedRecord[],
): LogRow[] {
  const stored = entries.map((entry) => cachedRow(STORED_ROWS, entry, storedRow));
  const seen = new Set(stored.map(rowSignature));
  const rows: LogRow[] = [];
  for (const record of live) {
    const row = cachedRow(LIVE_ROWS, record, liveRow);
    const key = rowSignature(row);
    if (!seen.has(key)) {
      seen.add(key);
      rows.push(row);
    }
  }
  rows.push(...stored);
  rows.sort((a, b) => timeMs(b.at) - timeMs(a.at));
  return foldRepeats(rows);
}

function lineOf(row: LogRow): string {
  return `${row.source}|${row.kind}|${row.freqHz}|${row.summary}`;
}

/**
 * Lines a node repeats, as a site's beacons do, keep the newest row and count the rest. A line
 * that holds time of its own, a call with a length or a clip to play, always keeps its row.
 */
export function foldRepeats(rows: readonly LogRow[]): LogRow[] {
  const folded: LogRow[] = [];
  const kept = new Map<string, number>();
  for (const row of rows) {
    const line = lineOf(row);
    const at = kept.get(line);
    const newer = at === undefined ? undefined : folded[at];
    if (
      at !== undefined &&
      newer !== undefined &&
      row.ambient &&
      newer.ambient &&
      timeMs(newer.at) - timeMs(row.at) < REPEAT_WINDOW_MS
    ) {
      folded[at] = { ...newer, repeats: newer.repeats + row.repeats };
      continue;
    }
    kept.set(line, folded.length);
    folded.push(row);
  }
  return folded;
}

function rowOf(
  at: string,
  kind: string,
  view: Presentation,
  freqHz: number,
  source: string,
  callsign: Callsign | null,
): Omit<LogRow, "key" | "live"> {
  return {
    at,
    kind,
    ambient: view.duration_ms == null && view.clip == null,
    station: view.entity ?? null,
    callsign,
    summary: view.summary,
    freqHz,
    source,
    fields: view.fields ?? [],
    clip: view.clip ?? null,
  };
}

export function storedRow(entry: DecoderLogEntry): LogRow {
  const view = entry.view ?? { summary: entry.summary, entity: entry.station };
  return {
    key: `stored:${entry.id}`,
    live: false,
    repeats: entry.repeats ?? 1,
    ...rowOf(
      entry.at,
      entry.kind,
      view,
      entry.freq_hz,
      entry.origin?.node ?? entry.node ?? "",
      entry.callsign ?? null,
    ),
  };
}

export function liveRow(record: DecodedRecord): LogRow {
  const row: LogRow = {
    key: "",
    live: true,
    repeats: 1,
    ...rowOf(
      record.at,
      record.event.kind,
      record.view ?? NO_VIEW,
      record.freq_hz,
      record.origin?.node ?? "",
      record.callsign ?? null,
    ),
  };
  row.key = `live:${rowSignature(row)}`;
  return row;
}

export function callsignTitle(callsign: Callsign): string {
  return `${callsign.country}, ${callsign.continent}, CQ ${callsign.cq_zone}, ITU ${callsign.itu_zone}`;
}

/**
 * Rows a clear removed: the server's count plus the live rows it never stored. Only the list view
 * knows which live rows are stored, so the grouped view counts the server alone.
 */
export function clearedCount(deleted: number, rows: readonly LogRow[], listed: boolean): number {
  return listed ? deleted + rows.filter((row) => row.live).length : deleted;
}

/** Stripes counted from the oldest row, so a row arriving on top leaves every stripe in place. */
export function stripedAt(index: number, count: number): boolean {
  return (count - 1 - index) % 2 === 1;
}

export function droppedNotice(lost: number, dropped: number): string | null {
  if (lost <= 0 && dropped <= 0) {
    return null;
  }
  const parts: string[] = [];
  if (lost > 0) {
    parts.push(`${lost} live ${frameWord(lost)} dropped`);
  }
  if (dropped > 0) {
    parts.push(`${dropped} ${frameWord(dropped)} never reached the log`);
  }
  return parts.join(" · ");
}

function frameWord(n: number): string {
  return n === 1 ? "frame" : "frames";
}

export function rowSignature(row: LogRow): string {
  return `${row.at}|${row.kind}|${row.source}|${row.station ?? ""}|${row.summary}`;
}

/**
 * One id per row that a live frame keeps once the log stores it, so an opened or anchored row
 * holds across a refetch. Rows that look the same get a count, keeping every id unique.
 */
export function rowIds(rows: readonly LogRow[]): string[] {
  const seen = new Map<string, number>();
  return rows.map((row) => {
    const signature = rowSignature(row);
    const repeat = seen.get(signature) ?? 0;
    seen.set(signature, repeat + 1);
    return repeat === 0 ? signature : `${signature}#${repeat}`;
  });
}

function timeMs(at: string): number {
  const ms = Date.parse(at);
  return Number.isNaN(ms) ? 0 : ms;
}

export function logDownloads(filter: DecoderLogFilter): DownloadChoice[] {
  return [
    { label: "CSV", href: decoderLogExportUrl("csv", filter), hint: "One row per decoded frame" },
    { label: "JSON", href: decoderLogExportUrl("json", filter), hint: "Every field of every row" },
    { label: "TXT", href: decoderLogExportUrl("txt", filter), hint: "One line per decoded frame" },
    { label: "ADIF", href: decoderLogExportUrl("adif", filter), hint: "Completed contacts" },
  ];
}

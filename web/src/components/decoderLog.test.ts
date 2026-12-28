import { describe, expect, it } from "vitest";
import type { DecodedRecord, DecoderEvent, DecoderLogEntry, Presentation } from "../lib/types";
import {
  buildRows,
  callsignTitle,
  clampColumnWidth,
  clearedCount,
  collectLive,
  DEFAULT_LOG_FILTER,
  defaultColumnWidths,
  droppedNotice,
  extendTail,
  FLEX_COLUMN,
  isFiltered,
  LOG_COLUMNS,
  type LogFilter,
  liveRow,
  liveTail,
  logDownloads,
  MAX_COLUMN_WIDTH,
  MIN_COLUMN_WIDTH,
  matchesFilter,
  nodeNames,
  readColumnWidths,
  resizeColumn,
  rowIds,
  stationOf,
  storedRow,
  stripedAt,
  toQuery,
  totalColumnWidth,
  writeColumnWidths,
} from "./decoderLog";

const LOG = "decoder_log:1";

const plane: DecoderEvent = { kind: "probe_station", data: {} };

const ship: DecoderEvent = { kind: "probe_other", data: {} };

const PLANE_VIEW: Presentation = {
  summary: "3C6444 · DLH123 · 35000 ft",
  entity: "3C6444",
  fields: [{ key: "icao", label: "ICAO", value: { type: "text", value: "3C6444" } }],
};

const SHIP_VIEW: Presentation = { summary: "211234560 · NORDLICHT", entity: "211234560" };

function entry(over: Partial<DecoderLogEntry> = {}): DecoderLogEntry {
  return {
    id: 1,
    at: "2026-08-09T12:00:00Z",
    kind: "probe_station",
    station: "3C6444",
    summary: "3C6444 · DLH123",
    freq_hz: 1_090_000_000,
    device_set: 0,
    channel: 0,
    event: plane,
    origin: { node: "probe", transmission: 0 },
    ...over,
  };
}

function record(over: Partial<DecodedRecord> = {}): DecodedRecord {
  return {
    at: "2026-08-09T12:00:01Z",
    event: plane,
    freq_hz: 1_090_000_000,
    device_set: 0,
    channel: 0,
    origin: { node: "probe", transmission: 0 },
    sinks: [LOG, "export:1"],
    view: PLANE_VIEW,
    ...over,
  };
}

function filter(over: Partial<LogFilter> = {}): LogFilter {
  return { ...DEFAULT_LOG_FILTER, ...over };
}

describe("toQuery", () => {
  const wires = { sink: LOG, wired: true };

  it("drops empty selects so a cleared filter is one query key, not two", () => {
    expect(toQuery(filter(), wires)).toEqual({ limit: 500, sink: LOG });
    expect(toQuery(filter({ q: "   " }), wires)).toEqual({ limit: 500, sink: LOG });
  });

  it("carries every set field, trimmed", () => {
    expect(toQuery(filter({ q: " nord ", limit: 100 }), wires)).toEqual({
      q: "nord",
      limit: 100,
      sink: LOG,
    });
  });

  it("asks by the sink node even when nothing is wired in yet", () => {
    expect(toQuery(filter(), { sink: LOG, wired: false })).toEqual({ limit: 500, sink: LOG });
  });
});

describe("isFiltered", () => {
  it("ignores the row limit", () => {
    expect(isFiltered(filter({ limit: 100 }))).toBe(false);
    expect(isFiltered(filter({ q: " x " }))).toBe(true);
  });
});

describe("matchesFilter", () => {
  it("searches station and summary case-insensitively", () => {
    expect(matchesFilter(record(), filter({ q: "DLH" }))).toBe(true);
    expect(matchesFilter(record(), filter({ q: "3c6444" }))).toBe(true);
    expect(matchesFilter(record(), filter({ q: "nordlicht" }))).toBe(false);
    expect(matchesFilter(record(), filter())).toBe(true);
  });

  it("finds what a transcriber heard", () => {
    const heard = record({ view: { ...PLANE_VIEW, text: "Fahrzeug 3 am Einsatzort" } });
    expect(matchesFilter(heard, filter({ q: "einsatzort" }))).toBe(true);
  });
});

describe("node names", () => {
  const names = new Map(
    nodeNames({ nodes: [{ id: "probe", label: " PMR 1 " }, { id: "x", label: "" }, { id: "y" }] }),
  );
  const call = record({ view: { summary: "NFM · 2.6 s" } });

  it("keeps only nodes the operator named", () => {
    expect([...names]).toEqual([["probe", "PMR 1"]]);
  });

  it("stands in for a station the decode does not name", () => {
    expect(stationOf(liveRow(call), names)).toBe("PMR 1");
    expect(stationOf(liveRow(record()), names)).toBe("3C6444");
    expect(stationOf(liveRow(call), new Map())).toBeNull();
  });

  it("finds a call by the name of the node that heard it", () => {
    expect(matchesFilter(call, filter({ q: "pmr 1" }), names)).toBe(true);
    expect(matchesFilter(record(), filter({ q: "pmr 1" }), names)).toBe(false);
  });
});

describe("collectLive", () => {
  const records = [
    record({ at: "2026-08-09T12:00:01Z" }),
    record({ at: "2026-08-09T12:00:03Z" }),
    record({ at: "2026-08-09T12:00:02Z", event: ship, view: SHIP_VIEW }),
  ];

  it("is listed newest first", () => {
    expect(buildRows([], collectLive(records, filter(), 0)).map((r) => r.at)).toEqual([
      "2026-08-09T12:00:03Z",
      "2026-08-09T12:00:02Z",
    ]);
  });

  it("honours the filter and the last clear", () => {
    expect(collectLive(records, filter({ q: "nordlicht" }), 0)).toHaveLength(1);
    expect(collectLive(records, filter(), Date.parse("2026-08-09T12:00:02Z"))).toHaveLength(1);
  });
});

describe("clearedCount", () => {
  it("counts the listed rows the log had not stored, in the list view only", () => {
    const rows = buildRows([entry()], [liveRow(record())]);
    expect(clearedCount(1, rows, true)).toBe(2);
    expect(clearedCount(900, rows, true)).toBe(900);
    expect(clearedCount(1, rows, false)).toBe(1);
  });
});

describe("live tail", () => {
  const [a, b, c, d] = ["01", "02", "03", "04"].map((s) =>
    record({ at: `2026-08-09T12:00:${s}Z` }),
  ) as [DecodedRecord, DecodedRecord, DecodedRecord, DecodedRecord];

  it("keeps frames the capped feed let go", () => {
    const tail = extendTail(liveTail([b, a]), [d, c], 10);
    expect(tail.gaps).toBe(1);
    const joined = extendTail(extendTail(liveTail([b, a]), [c, b], 10), [d, c], 10);
    expect(joined.records).toEqual([d, c, b, a]);
    expect(joined.gaps).toBe(0);
  });

  it("holds no more than the cap", () => {
    expect(extendTail(liveTail([b, a]), [c, b, a], 2).records).toEqual([c, b]);
  });

  it("starts over with a feed that starts over", () => {
    const emptied = extendTail(liveTail([b, a]), [], 10);
    expect(emptied).toEqual({ feed: [], records: [], gaps: 1 });
    expect(extendTail(emptied, [c], 10)).toEqual({ feed: [c], records: [c], gaps: 1 });
  });
});

describe("buildRows", () => {
  it("counts a line a node repeats instead of listing it again", () => {
    const rows = buildRows(
      [],
      [
        liveRow(record({ at: "2026-08-09T12:00:00Z" })),
        liveRow(record({ at: "2026-08-09T12:00:01Z" })),
        liveRow(record({ at: "2026-08-09T12:00:02Z" })),
      ],
    );
    expect(rows).toHaveLength(1);
    expect(rows[0]?.repeats).toBe(3);
    expect(rows[0]?.at).toBe("2026-08-09T12:00:02Z");
  });

  it("counts a line that comes back between other lines", () => {
    const rows = buildRows(
      [],
      [
        liveRow(record({ at: "2026-08-09T12:00:00Z" })),
        liveRow(record({ at: "2026-08-09T12:00:01Z", event: ship, view: SHIP_VIEW })),
        liveRow(record({ at: "2026-08-09T12:00:02Z" })),
      ],
    );
    expect(rows.map((row) => row.repeats)).toEqual([2, 1]);
  });

  it("keeps a row of its own for a line that says something else", () => {
    const rows = buildRows(
      [],
      [
        liveRow(record({ at: "2026-08-09T12:00:00Z" })),
        liveRow(record({ at: "2026-08-09T12:00:01Z", event: ship, view: SHIP_VIEW })),
      ],
    );
    expect(rows.map((row) => row.repeats)).toEqual([1, 1]);
  });

  it("starts a row again once the repeat window has passed", () => {
    const rows = buildRows(
      [],
      [
        liveRow(record({ at: "2026-08-09T12:00:00Z" })),
        liveRow(record({ at: "2026-08-09T12:10:00Z" })),
      ],
    );
    expect(rows).toHaveLength(2);
  });

  it("does not count again what a stored row already counts", () => {
    const rows = buildRows(
      [entry({ at: "2026-08-09T12:00:02Z", view: PLANE_VIEW, repeats: 3 })],
      [
        liveRow(record({ at: "2026-08-09T12:00:00Z" })),
        liveRow(record({ at: "2026-08-09T12:00:01Z" })),
        liveRow(record({ at: "2026-08-09T12:00:03Z" })),
      ],
    );
    expect(rows.map((row) => row.repeats)).toEqual([4]);
  });

  it("puts live rows above the stored page and marks them", () => {
    const rows = buildRows([entry()], [liveRow(record())]);
    expect(rows.map((r) => r.live)).toEqual([true, false]);
    expect(rows[0]?.summary).toBe("3C6444 · DLH123 · 35000 ft");
  });

  it("orders the tail and the stored page as one table", () => {
    const rows = buildRows(
      [
        entry({ id: 2, at: "2026-08-09T12:00:04Z", summary: "one" }),
        entry({ at: "2026-08-09T12:00:00Z", summary: "two" }),
      ],
      [
        liveRow(record({ at: "2026-08-09T12:00:05Z" })),
        liveRow(record({ at: "2026-08-09T12:00:02Z", event: ship, view: SHIP_VIEW })),
      ],
    );
    expect(rows.map((r) => r.at)).toEqual([
      "2026-08-09T12:00:05Z",
      "2026-08-09T12:00:04Z",
      "2026-08-09T12:00:02Z",
      "2026-08-09T12:00:00Z",
    ]);
  });

  it("drops a live frame the stored page already carries", () => {
    const stored = entry({ at: "2026-08-09T12:00:01Z", view: PLANE_VIEW });
    const rows = buildRows([stored], [liveRow(record())]);
    expect(rows.map((r) => r.live)).toEqual([false]);
  });

  it("keeps the newest rows within the limit", () => {
    const live = [liveRow(record({ at: "2026-08-09T12:00:05Z" }))];
    expect(buildRows([entry(), entry({ id: 2 })], live, 2).map((r) => r.live)).toEqual([
      true,
      false,
    ]);
  });

  it("gives a live frame and its stored copy the same signature", () => {
    const stored = storedRow(entry({ at: "2026-08-09T12:00:01Z", view: PLANE_VIEW }));
    expect(stored.signature).toBe(liveRow(record()).signature);
  });

  it("hands back the same row objects for the same entries and records", () => {
    const entries = [entry({ at: "2026-08-09T12:00:00Z" })];
    const records = [record({ at: "2026-08-09T12:00:05Z" })];
    const first = buildRows(entries, collectLive(records, filter(), 0));
    const again = buildRows(entries, collectLive(records, filter(), 0));
    expect(again[0]).toBe(first[0]);
    expect(again[1]).toBe(first[1]);
  });

  it("ids a live row and its stored copy alike, and twins apart", () => {
    const live = liveRow(record());
    const stored = storedRow(entry({ at: "2026-08-09T12:00:01Z", view: PLANE_VIEW }));
    expect(rowIds([live])).toEqual(rowIds([stored]));
    const [first, second] = rowIds([stored, stored]);
    expect(second).not.toBe(first);
  });

  it("keys rows uniquely even when two identical frames arrive at the same instant", () => {
    const twins = [liveRow(record()), liveRow(record())];
    const rows = buildRows([entry(), entry({ id: 2 })], twins);
    expect(new Set(rows.map((r) => r.key)).size).toBe(rows.length);
  });
});

describe("stripedAt", () => {
  it("keeps every stripe when a row arrives on top", () => {
    const before = [0, 1, 2].map((index) => stripedAt(index, 3));
    const after = [1, 2, 3].map((index) => stripedAt(index, 4));
    expect(after).toEqual(before);
    expect(before).toEqual([false, true, false]);
  });
});

describe("row projection", () => {
  it("reads a stored row from its presented view", () => {
    expect(storedRow(entry({ view: SHIP_VIEW }))).toMatchObject({
      key: "stored:1",
      station: "211234560",
      summary: "211234560 · NORDLICHT",
      live: false,
    });
    expect(storedRow(entry({ station: null }))).toMatchObject({
      station: null,
      summary: "3C6444 · DLH123",
    });
  });

  it("carries the resolved country of a callsign", () => {
    const germany = {
      call: "DL1ABC",
      country: "Fed. Rep. of Germany",
      prefix: "DL",
      continent: "EU",
      cq_zone: 14,
      itu_zone: 28,
    };
    expect(storedRow(entry({ callsign: germany })).callsign).toEqual(germany);
    expect(liveRow(record({ callsign: germany })).callsign).toEqual(germany);
    expect(liveRow(record()).callsign).toBeNull();
    expect(callsignTitle(germany)).toBe("Fed. Rep. of Germany, EU, CQ 14, ITU 28");
  });

  it("takes fields and the clip from the view", () => {
    const row = liveRow(
      record({
        view: { ...PLANE_VIEW, clip: { url: "/api/calls/1/audio", media_type: "audio/wav" } },
      }),
    );
    expect(row.fields).toEqual(PLANE_VIEW.fields);
    expect(row.clip?.url).toBe("/api/calls/1/audio");
  });
});

describe("droppedNotice", () => {
  it("stays silent only when nothing was lost", () => {
    expect(droppedNotice(0, 0)).toBeNull();
    expect(droppedNotice(1, 0)).toBe("1 live frame dropped");
    expect(droppedNotice(0, 12)).toBe("12 frames never reached the log");
    expect(droppedNotice(2, 12)).toBe("2 live frames dropped · 12 frames never reached the log");
  });
});

function fakeStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear: () => map.clear(),
    getItem: (key: string) => map.get(key) ?? null,
    key: (index: number) => [...map.keys()][index] ?? null,
    removeItem: (key: string) => map.delete(key),
    setItem: (key: string, value: string) => map.set(key, value),
  };
}

function useStorage(store: Storage | undefined): void {
  Object.defineProperty(globalThis, "localStorage", {
    value: store,
    configurable: true,
    writable: true,
  });
}

describe("column widths", () => {
  it("starts from the declared defaults", () => {
    const widths = defaultColumnWidths();
    expect(Object.keys(widths)).toEqual(LOG_COLUMNS.map((column) => column.key));
    expect(totalColumnWidth(widths)).toBe(
      LOG_COLUMNS.reduce((sum, column) => sum + column.width, 0),
    );
  });

  it("clamps to the allowed range and rounds to whole pixels", () => {
    expect(clampColumnWidth(MIN_COLUMN_WIDTH - 40)).toBe(MIN_COLUMN_WIDTH);
    expect(clampColumnWidth(MAX_COLUMN_WIDTH + 40)).toBe(MAX_COLUMN_WIDTH);
    expect(clampColumnWidth(120.4)).toBe(120);
    expect(clampColumnWidth(Number.NaN)).toBe(MIN_COLUMN_WIDTH);
  });

  it("resizes one column without touching the others", () => {
    const widths = defaultColumnWidths();
    const next = resizeColumn(widths, "station", 240);
    expect(next.station).toBe(240);
    expect(next.summary).toBe(widths.summary);
    expect(widths.station).toBe(defaultColumnWidths().station);
  });

  it("round-trips through storage", () => {
    useStorage(fakeStorage());
    writeColumnWidths(resizeColumn(defaultColumnWidths(), "kind", 200));
    expect(readColumnWidths().kind).toBe(200);
  });

  it("keeps the flex column off storage so it always fills the panel", () => {
    const store = fakeStorage();
    useStorage(store);
    store.setItem(
      "sdrmm.decoderLog.columns",
      JSON.stringify({ ...defaultColumnWidths(), [FLEX_COLUMN]: 900 }),
    );
    expect(readColumnWidths()[FLEX_COLUMN]).toBe(defaultColumnWidths()[FLEX_COLUMN]);
    expect(totalColumnWidth(readColumnWidths())).toBe(totalColumnWidth(defaultColumnWidths()));
    useStorage(undefined);
  });

  it("falls back to defaults on missing, corrupt or bogus storage", () => {
    useStorage(undefined);
    expect(readColumnWidths()).toEqual(defaultColumnWidths());

    const store = fakeStorage();
    useStorage(store);
    store.setItem("sdrmm.decoderLog.columns", "{not json");
    expect(readColumnWidths()).toEqual(defaultColumnWidths());

    store.setItem(
      "sdrmm.decoderLog.columns",
      JSON.stringify({ kind: "wide", station: 9000, bogus: 12 }),
    );
    const widths = readColumnWidths();
    expect(widths.kind).toBe(defaultColumnWidths().kind);
    expect(widths.station).toBe(MAX_COLUMN_WIDTH);
    expect(Object.keys(widths)).toEqual(LOG_COLUMNS.map((column) => column.key));

    useStorage(undefined);
  });
});

describe("logDownloads", () => {
  it("offers every format over the same filter", () => {
    const choices = logDownloads({ limit: 200, sink: "export:1", q: "wx" });
    expect(choices.map((choice) => choice.label)).toEqual(["CSV", "JSON", "TXT", "ADIF"]);
    for (const choice of choices) {
      expect(choice.href).toContain("sink=export%3A1");
      expect(choice.href).toContain("q=wx");
    }
    expect(choices[0]?.href).toContain("csv");
    expect(choices[1]?.href).toContain("json");
    expect(choices[2]?.href).toContain("txt");
    expect(choices[3]?.href).toContain("adif");
  });
});

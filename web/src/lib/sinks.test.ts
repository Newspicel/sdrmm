import { afterEach, describe, expect, it, vi } from "vitest";
import { sinkEntity, sinkRecord } from "../test/sinks";
import {
  EMPTY_SINK,
  groupsOf,
  SINK_HIDE_MS,
  SINK_RECORDS,
  SinkHub,
  type SinkSocket,
  snapshotView,
  updatedView,
  useSinkStore,
} from "./sinks";
import type { CapturedImage, ClientCommand, DecoderEvent } from "./types";

const PLANE: DecoderEvent = { kind: "probe_station", data: {} };
const TEXT: DecoderEvent = { kind: "probe_text", data: {} };

function picture(id: number): CapturedImage {
  return {
    id,
    node: "probe_picture",
    sinks: ["screen"],
    device_set: 1,
    channel: 2,
    at: "2026-08-16T10:00:00Z",
    freq_hz: 14_230_000,
    source: "probe_picture",
    mode: "Martin M1",
    width: 320,
    height: 256,
    lines: 256,
    complete: true,
  };
}

function plane(source: string) {
  return sinkEntity(source, "probe_station", "3C6444", PLANE, { summary: "DLH123" });
}

describe("sink feeds", () => {
  afterEach(() => useSinkStore.getState().reset());

  it("keeps the newest record first and applies upserts and removals", () => {
    const view = snapshotView({
      entities: [plane("north")],
      records: [
        sinkRecord("probe_text", TEXT, { summary: "1" }),
        sinkRecord("probe_text", TEXT, { summary: "2" }),
      ],
      tracks: [],
      surfaces: [],
      lost: 0,
    });
    expect(view.records.map((record) => record.view?.summary)).toEqual(["2", "1"]);

    const next = updatedView(view, {
      upserts: [plane("south")],
      removed: [plane("north").key],
      records: [sinkRecord("probe_text", TEXT, { summary: "3" })],
      lost: 2,
    });

    expect(next.entities.map((entity) => entity.key.source)).toEqual(["south"]);
    expect(next.records[0]?.view?.summary).toBe("3");
    expect(next.lost).toBe(2);
  });

  it("clears a node's view but keeps its lost count", () => {
    useSinkStore.setState({
      sinks: {
        readout: { ...EMPTY_SINK, entities: [plane("north")], lost: 3 },
        other: { ...EMPTY_SINK, entities: [plane("south")] },
      },
    });
    useSinkStore.getState().clear("readout");
    const { sinks } = useSinkStore.getState();
    expect(sinks.readout).toEqual({ ...EMPTY_SINK, lost: 3 });
    expect(sinks.other?.entities).toHaveLength(1);
  });

  it("drops tracks only when an update says the list is empty", () => {
    const track = { source: "gps", trail: [] };
    const tracked = updatedView(EMPTY_SINK, { tracks: [track], lost: 0 });
    expect(updatedView(tracked, { lost: 0 }).tracks).toEqual([track]);
    expect(updatedView(tracked, { tracks: [], lost: 0 }).tracks).toEqual([]);
  });

  it("replaces the gallery only when an update lists pictures", () => {
    const shown = updatedView(EMPTY_SINK, { pictures: [picture(1), picture(2)], lost: 0 });
    expect(shown.pictures.map((held) => held.id)).toEqual([2, 1]);
    expect(updatedView(shown, { lost: 0 }).pictures).toBe(shown.pictures);
    expect(updatedView(shown, { pictures: [picture(2)], lost: 0 }).pictures).toHaveLength(1);
  });

  it("caps its records", () => {
    const many = Array.from({ length: SINK_RECORDS + 5 }, (_, n) =>
      sinkRecord("probe_text", TEXT, { summary: String(n) }),
    );
    expect(updatedView(EMPTY_SINK, { records: many, lost: 0 }).records).toHaveLength(SINK_RECORDS);
  });

  it("groups by source and kind", () => {
    const groups = groupsOf({
      ...EMPTY_SINK,
      entities: [plane("north"), plane("south")],
      records: [sinkRecord("probe_text", TEXT, { summary: "CQ" })],
    });
    expect(groups.map((group) => `${group.source}/${group.kind}`)).toEqual([
      "north/probe_station",
      "probe_text/probe_text",
      "south/probe_station",
    ]);
  });

  it("subscribes a sink once while anything watches it", () => {
    const sent: ClientCommand[] = [];
    const socket: SinkSocket = {
      send: (command) => sent.push(command),
      isConnected: () => true,
      on: () => () => {},
    };
    const hub = new SinkHub();
    hub.attach(socket);

    const first = hub.watch("map");
    const second = hub.watch("map");
    first();
    expect(sent).toEqual([{ type: "SubscribeSink", data: { node: "map" } }]);
    second();
    expect(sent.at(-1)).toEqual({ type: "UnsubscribeSink", data: { node: "map" } });
  });

  it("lets go of every feed of a tab hidden for a while and takes them back", () => {
    vi.useFakeTimers();
    const sent: ClientCommand[] = [];
    const hub = new SinkHub();
    hub.attach({
      send: (command) => sent.push(command),
      isConnected: () => true,
      on: () => () => {},
    });
    hub.watch("map");
    sent.length = 0;

    hub.setVisible(false);
    vi.advanceTimersByTime(SINK_HIDE_MS - 1);
    hub.setVisible(true);
    vi.advanceTimersByTime(SINK_HIDE_MS);
    expect(sent).toEqual([]);

    hub.setVisible(false);
    vi.advanceTimersByTime(SINK_HIDE_MS);
    expect(sent).toEqual([{ type: "UnsubscribeSink", data: { node: "map" } }]);
    hub.watch("log");
    expect(sent).toHaveLength(1);

    hub.setVisible(true);
    expect(sent.slice(1)).toEqual([
      { type: "SubscribeSink", data: { node: "map" } },
      { type: "SubscribeSink", data: { node: "log" } },
    ]);
    vi.useRealTimers();
  });

  it("stores snapshots and updates per node", () => {
    const store = useSinkStore.getState();
    store.observe({
      type: "SinkSnapshot",
      data: {
        node: "map",
        feed: { entities: [plane("north")], records: [], tracks: [], surfaces: [], lost: 0 },
      },
    });
    store.observe({
      type: "SinkUpdate",
      data: { node: "readout", update: { upserts: [plane("south")], lost: 0 } },
    });

    expect(useSinkStore.getState().sinks.map?.entities).toHaveLength(1);
    expect(useSinkStore.getState().sinks.readout?.entities[0]?.key.source).toBe("south");
  });
});

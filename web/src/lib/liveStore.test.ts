import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { arrayStatus } from "../test/fixtures";
import "./liveStores";
import {
  connectionLost,
  type Ending,
  endsOn,
  forgetLiveNodes,
  liveStores,
  observeLive,
  type RegisteredStore,
} from "./liveStore";
import { useMessageDrafts } from "./messageDrafts";
import { useRefusalStore } from "./refusals";
import type { ServerEvent } from "./types";

function event(type: string, data: unknown): ServerEvent {
  return { type, data } as unknown as ServerEvent;
}

function status(type: string, node: string): ServerEvent {
  return event(type, { status: { node } });
}

const SEEDS: Readonly<Record<string, (node: string) => ServerEvent>> = {
  activity: (node) =>
    event("NodeActivity", {
      ports: [{ node, port: "events", emitted: 1, delivered: 1, unrouted: 0, ignored: 0, lost: 0 }],
    }),
  aim: (node) => status("AimUpdate", node),
  audioFile: (node) => status("AudioFileUpdate", node),
  arrays: (node) => event("ArrayUpdate", { status: arrayStatus(node) }),
  atlas: (node) => status("AtlasUpdate", node),
  channelStatus: (node) => event("ChannelStatus", { node, status: { readouts: [] } }),
  fusion: (node) => event("DfFusionUpdate", { node, state: { samples: 1 } }),
  hunt: (node) => event("HuntUpdate", { device_set: 1, status: { settings: { node } } }),
  levels: () =>
    event("ChannelLevels", {
      device_set: 1,
      levels: [{ channel: 0, level_db: -20, peak_db: -10, open: true }],
      lanes: [{ stream: 0, peak_db: -6 }],
    }),
  pipeline: () => event("PipelineHealth", { queues: [], websocket: { oldest_ms: 0, dropped: 0 } }),
  position: (node) =>
    event("PositionChanged", {
      node,
      fix: { latitude: 52, longitude: 13, time: "2026-09-29T12:00:00Z" },
    }),
  presence: () => event("Peers", { you: 1, peers: [{ id: 1, name: "a", hue: 1 }] }),
  processors: (node) => event("ProcessorUpdate", { node, view: {} }),
  readouts: () => event("DeviceReadouts", { device_set: 1, readouts: [] }),
  rotator: (node) => status("RotatorUpdate", node),
  satellite: (node) => status("SatelliteUpdate", node),
  scanner: (node) => event("ScannerUpdate", { device_set: 1, status: { settings: { node } } }),
  schedule: (node) => status("ScheduleUpdate", node),
  sinks: (node) =>
    event("SinkSnapshot", {
      node,
      feed: { entities: [], records: [], tracks: [], surfaces: [], lost: 0 },
    }),
  skyMap: (node) => status("SkyMapUpdate", node),
  skyScan: (node) => status("SkyScanUpdate", node),
  spectrometer: (node) => status("SpectrometerUpdate", node),
  spectrumMonitor: (node) => status("SpectrumMonitorUpdate", node),
  starTracker: (node) => status("StarTrackerUpdate", node),
  survey: (node) =>
    event("SurveyUpdate", { node, update: { cells: 0, recording: true, dropped: 0 } }),
  transcriber: (node) => status("TranscriberUpdate", node),
};

/** Stores the client fills by itself, seeded by the action that fills them. */
const MADE: Readonly<Record<string, (node: string) => void>> = {
  messageDrafts: (node) => useMessageDrafts.getState().draft(node, { text: "hi" }),
  refusals: (node) => useRefusalStore.getState().flag(node, "Tune: held", "action", "Tune"),
};

const HELLO = event("Hello", { revision: 1, protocol: 1 });
const SWITCHED = event("WorkspaceSwitched", {
  id: 2,
  report: { bound: [], created: 0, opened: 0 },
});

const ENDS: readonly [Ending, () => void][] = [
  ["hello", () => observeLive(HELLO)],
  ["lost", connectionLost],
  ["switched", () => observeLive(SWITCHED)],
];

function seedEvent(name: string, node: string): ServerEvent {
  const make = SEEDS[name];
  if (make === undefined) {
    throw new Error(`no seed for the live store ${name}`);
  }
  return make(node);
}

function seed({ name, store }: RegisteredStore, node: string): void {
  const make = MADE[name];
  if (make === undefined) {
    store.getState().observe(seedEvent(name, node));
  } else {
    make(node);
  }
  vi.runOnlyPendingTimers();
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-09-29T12:00:00Z"));
  for (const { store } of liveStores()) {
    store.getState().reset();
  }
});

afterEach(() => {
  vi.useRealTimers();
});

describe("live stores", () => {
  it("each has a seed and a unique name", () => {
    const names = liveStores().map((live) => live.name);
    expect(new Set(names).size).toBe(names.length);
    expect(names.toSorted()).toEqual([...Object.keys(SEEDS), ...Object.keys(MADE)].toSorted());
  });

  for (const [ending, end] of ENDS) {
    it(`empty on ${ending} exactly when their lifetime ends there`, () => {
      for (const live of liveStores()) {
        seed(live, "n");
        const seeded = live.store.getState();
        live.store.getState().reset();
        const reset = live.store.getState();
        expect(reset, live.name).not.toEqual(seeded);
        live.store.setState(seeded, true);
        end();
        const want = endsOn(live.lifetime, ending) ? reset : seeded;
        expect(live.store.getState(), `${live.name} on ${ending}`).toEqual(want);
      }
    });
  }

  it("forget only the nodes that left", () => {
    for (const live of liveStores().filter((store) => store.forgetsNodes)) {
      seed(live, "m");
      const kept = live.store.getState();
      live.store.getState().reset();
      seed(live, "n");
      seed(live, "m");
      forgetLiveNodes(["n"]);
      expect(live.store.getState(), live.name).toEqual(kept);
    }
  });

  it("drop a flush still pending when they end", () => {
    for (const live of liveStores().filter((store) => store.flushMs !== undefined)) {
      const empty = live.store.getState();
      live.store.getState().observe(seedEvent(live.name, "n"));
      observeLive(HELLO);
      vi.advanceTimersByTime(live.flushMs ?? 0);
      expect(live.store.getState(), live.name).toEqual(empty);
    }
  });
});

const MODULES = import.meta.glob(["./**/*.{ts,tsx}", "!./**/*.test.{ts,tsx}", "!./**/*.d.ts"]);

function isEventStore(value: unknown): value is { getState: () => { observe?: unknown } } {
  return (
    typeof value === "function" &&
    "getState" in value &&
    typeof value.getState === "function" &&
    typeof value.getState().observe === "function"
  );
}

describe("the live store index", () => {
  it("holds every store the server feeds", async () => {
    const indexed = new Set(liveStores().map((live) => live.store));
    const missing: string[] = [];
    for (const [path, load] of Object.entries(MODULES)) {
      const exports = (await load()) as Record<string, unknown>;
      for (const [name, value] of Object.entries(exports)) {
        if (isEventStore(value) && !indexed.has(value as never)) {
          missing.push(`${path}: ${name}`);
        }
      }
    }
    expect(missing).toEqual([]);
  });
});

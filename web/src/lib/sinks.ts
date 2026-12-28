import { useEffect } from "react";
import { omitNodes } from "./byNode";
import type { Listener, Unsubscribe } from "./listeners";
import { defineLiveStore } from "./liveStore";
import type {
  CapturedImage,
  ClientCommand,
  DecodedRecord,
  Entity,
  EntityKey,
  EventKind,
  PositionTrack,
  PropagationView,
  SinkFeed,
  SinkUpdate,
  SurfaceRef,
} from "./types";

export const SINK_RECORDS = 500;
export const SINK_PICTURES = 64;

export interface SinkView {
  entities: readonly Entity[];
  records: readonly DecodedRecord[];
  tracks: readonly PositionTrack[];
  surfaces: readonly SurfaceRef[];
  pictures: readonly CapturedImage[];
  propagation: PropagationView | null;
  lost: number;
}

export interface SinkGroup {
  source: string;
  kind: EventKind;
  entities: readonly Entity[];
  records: readonly DecodedRecord[];
}

export const EMPTY_SINK: SinkView = Object.freeze({
  entities: [],
  records: [],
  tracks: [],
  surfaces: [],
  pictures: [],
  propagation: null,
  lost: 0,
});

export function entityKey(key: EntityKey): string {
  return `${key.source}\u0000${key.kind}\u0000${key.id}`;
}

export function snapshotView(feed: SinkFeed): SinkView {
  return {
    entities: feed.entities,
    records: feed.records.toReversed().slice(0, SINK_RECORDS),
    tracks: feed.tracks,
    surfaces: feed.surfaces,
    pictures: (feed.pictures ?? []).toReversed().slice(0, SINK_PICTURES),
    propagation: feed.propagation ?? null,
    lost: feed.lost,
  };
}

function mergedEntities(
  current: readonly Entity[],
  upserts: readonly Entity[],
  removed: readonly EntityKey[],
): readonly Entity[] {
  if (upserts.length === 0 && removed.length === 0) {
    return current;
  }
  const byKey = new Map(current.map((entity) => [entityKey(entity.key), entity]));
  for (const key of removed) {
    byKey.delete(entityKey(key));
  }
  for (const entity of upserts) {
    byKey.set(entityKey(entity.key), entity);
  }
  return [...byKey.values()];
}

export function updatedView(view: SinkView, update: SinkUpdate): SinkView {
  const added = update.records ?? [];
  return {
    entities: mergedEntities(view.entities, update.upserts ?? [], update.removed ?? []),
    records:
      added.length === 0
        ? view.records
        : added.toReversed().concat(view.records).slice(0, SINK_RECORDS),
    tracks: update.tracks ?? view.tracks,
    surfaces: update.surfaces ?? view.surfaces,
    pictures:
      update.pictures == null
        ? view.pictures
        : update.pictures.toReversed().slice(0, SINK_PICTURES),
    propagation: update.propagation ?? view.propagation,
    lost: update.lost,
  };
}

type Sinks = { sinks: Readonly<Record<string, SinkView>> };

export const useSinkStore = defineLiveStore<Sinks, { clear: (node: string) => void }>({
  name: "sinks",
  lifetime: "server",
  initial: () => ({ sinks: {} }),
  observe: (event, set) => {
    if (event.type === "SinkSnapshot") {
      const { node, feed } = event.data;
      set((state) => ({ sinks: { ...state.sinks, [node]: snapshotView(feed) } }));
    } else if (event.type === "SinkUpdate") {
      const { node, update } = event.data;
      set((state) => ({
        sinks: { ...state.sinks, [node]: updatedView(state.sinks[node] ?? EMPTY_SINK, update) },
      }));
    }
  },
  forgetNodes: (state, nodes) => ({ sinks: omitNodes(state.sinks, nodes) }),
  actions: (set) => ({
    clear: (node) =>
      set((state) => ({
        sinks: { ...state.sinks, [node]: { ...EMPTY_SINK, lost: state.sinks[node]?.lost ?? 0 } },
      })),
  }),
});

export interface SinkSocket {
  send(command: ClientCommand): void;
  isConnected(): boolean;
  on<K extends "status" | "event">(kind: K, listener: Listener<K>): Unsubscribe;
}

/** How long a hidden tab keeps its feeds, so a quick look away costs no fresh snapshots. */
export const SINK_HIDE_MS = 5_000;

export class SinkHub {
  private hidden = false;
  private hiding: ReturnType<typeof setTimeout> | null = null;
  private socket: SinkSocket | null = null;
  private unsubscribes: Unsubscribe[] = [];
  private readonly watchers = new Map<string, number>();

  attach(socket: SinkSocket): void {
    if (this.socket === socket) {
      return;
    }
    this.detach();
    this.socket = socket;
    this.unsubscribes = [
      socket.on("status", (connected) => {
        if (connected) {
          this.resubscribe();
        }
      }),
    ];
    this.resubscribe();
  }

  detach(): void {
    this.socket = null;
    for (const unsubscribe of this.unsubscribes) {
      unsubscribe();
    }
    this.unsubscribes = [];
  }

  watch(node: string): () => void {
    const count = this.watchers.get(node) ?? 0;
    this.watchers.set(node, count + 1);
    if (count === 0) {
      this.send({ type: "SubscribeSink", data: { node } });
    }
    return () => {
      const left = (this.watchers.get(node) ?? 1) - 1;
      if (left > 0) {
        this.watchers.set(node, left);
        return;
      }
      this.watchers.delete(node);
      this.send({ type: "UnsubscribeSink", data: { node } });
      useSinkStore.getState().forget([node]);
    };
  }

  /** Lets go of every feed once the tab has been hidden a while. The snapshot each one starts
   * from on return replaces what the store kept. */
  setVisible(visible: boolean): void {
    if (this.hiding !== null) {
      clearTimeout(this.hiding);
      this.hiding = null;
    }
    if (!visible) {
      this.hiding = setTimeout(() => this.hide(), SINK_HIDE_MS);
    } else if (this.hidden) {
      this.hidden = false;
      this.resubscribe();
    }
  }

  private hide(): void {
    this.hiding = null;
    for (const node of this.watchers.keys()) {
      this.send({ type: "UnsubscribeSink", data: { node } });
    }
    this.hidden = true;
  }

  watched(): string[] {
    return [...this.watchers.keys()];
  }

  private resubscribe(): void {
    for (const node of this.watchers.keys()) {
      this.send({ type: "SubscribeSink", data: { node } });
    }
  }

  private send(command: ClientCommand): void {
    if (!this.hidden && this.socket?.isConnected() === true) {
      this.socket.send(command);
    }
  }
}

export const sinkHub = new SinkHub();

export function useSinkFeed(node: string): SinkView {
  useEffect(() => sinkHub.watch(node), [node]);
  return useSinkStore((state) => state.sinks[node] ?? EMPTY_SINK);
}

function sourceOf(record: DecodedRecord): string {
  return record.origin?.node ?? "";
}

export function groupsOf(view: SinkView): SinkGroup[] {
  const groups = new Map<string, SinkGroup>();
  const groupOf = (source: string, kind: EventKind): SinkGroup => {
    const key = `${source}\u0000${kind}`;
    let group = groups.get(key);
    if (group === undefined) {
      group = { source, kind, entities: [], records: [] };
      groups.set(key, group);
    }
    return group;
  };
  for (const record of view.records) {
    (groupOf(sourceOf(record), record.event.kind).records as DecodedRecord[]).push(record);
  }
  for (const entity of view.entities) {
    (groupOf(entity.key.source, entity.key.kind).entities as Entity[]).push(entity);
  }
  return [...groups.values()].toSorted(
    (a, b) => a.source.localeCompare(b.source) || a.kind.localeCompare(b.kind),
  );
}

export function lastSeenMs(entity: Pick<Entity, "last_seen">): number {
  const at = Date.parse(entity.last_seen);
  return Number.isNaN(at) ? Date.now() : at;
}

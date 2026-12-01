import { create, type StoreApi, type UseBoundStore } from "zustand";
import { omitNodes } from "./byNode";
import type { ServerEvent } from "./types";

/**
 * What a store's state belongs to, and so what ends it: the socket it came over, the server run
 * that sent it, the workspace that run has open, or this client, for what it made of that
 * workspace. The greeting a server sends on Hello and again after a workspace switch refills what
 * ends there; nothing refills what a client made, so only a switch ends it.
 */
export type Lifetime = "connection" | "server" | "workspace" | "client";

export type Ending = "lost" | "hello" | "switched";

const ENDINGS: Readonly<Record<Lifetime, readonly Ending[]>> = {
  connection: ["lost", "hello"],
  server: ["hello"],
  workspace: ["hello", "switched"],
  client: ["switched"],
};

export function endsOn(lifetime: Lifetime, ending: Ending): boolean {
  return ENDINGS[lifetime].includes(ending);
}

function endingOf(event: ServerEvent): Ending | null {
  switch (event.type) {
    case "Hello":
      return "hello";
    case "WorkspaceSwitched":
      return "switched";
    default:
      return null;
  }
}

export type Update<S> = Partial<S> | ((state: S) => Partial<S>);
export type Write<S> = (update: Update<S>) => void;
export type Forget<S> = (state: S, nodes: readonly string[]) => Partial<S>;

interface SpecBase<S, A> {
  /** Unique among live stores. */
  name: string;
  initial: () => S;
  observe?: (event: ServerEvent, set: Write<S>, get: () => S) => void;
  actions?: (set: Write<S>, get: () => S) => A;
  /** What survives a reset, such as a trail drawn from readings the server cannot send again. */
  kept?: (state: S) => Partial<S>;
  /** Publishes what observe writes at most this often, so a stream of events renders once. */
  flushMs?: number;
}

/** A store of a workspace's nodes must say how to drop a removed node. */
type WorkspaceSpec<S, A> = SpecBase<S, A> & {
  lifetime: "workspace" | "client";
  forgetNodes: Forget<S>;
};

export type LiveSpec<S, A> =
  | WorkspaceSpec<S, A>
  | (SpecBase<S, A> & { lifetime: "connection" | "server"; forgetNodes?: Forget<S> });

export interface LiveApi {
  observe: (event: ServerEvent) => void;
  reset: () => void;
  forget: (nodes: readonly string[]) => void;
}

export type LiveState<S, A = object> = S & A & LiveApi;
export type LiveStore<S, A = object> = UseBoundStore<StoreApi<LiveState<S, A>>>;

export interface RegisteredStore {
  name: string;
  lifetime: Lifetime;
  flushMs: number | undefined;
  forgetsNodes: boolean;
  store: StoreApi<LiveApi>;
}

const registry = new Map<string, RegisteredStore>();

/** Every store that ends with a socket, a server run or a workspace. */
export function liveStores(): readonly RegisteredStore[] {
  return [...registry.values()];
}

/** Hands a server event to every live store; the socket's one way into them, so none misses a reset. */
export function observeLive(event: ServerEvent): void {
  for (const { store } of registry.values()) {
    store.getState().observe(event);
  }
}

/** Empties what only an open socket keeps current, so no meter freezes while it is down. */
export function connectionLost(): void {
  for (const { lifetime, store } of registry.values()) {
    if (endsOn(lifetime, "lost")) {
      store.getState().reset();
    }
  }
}

/** Drops the state of removed nodes from every live store. */
export function forgetLiveNodes(nodes: readonly string[]): void {
  for (const { store } of registry.values()) {
    store.getState().forget(nodes);
  }
}

export function defineLiveStore<S extends object, A extends object = object>(
  spec: LiveSpec<S, A>,
): LiveStore<S, A> {
  const store = create<LiveState<S, A>>()((set, get) =>
    liveState(spec, set as (update: Update<S>) => void, get),
  );
  registry.set(spec.name, {
    name: spec.name,
    lifetime: spec.lifetime,
    flushMs: spec.flushMs,
    forgetsNodes: spec.forgetNodes !== undefined,
    store,
  });
  return store;
}

function merged<S>(base: S, update: Update<S>): S {
  return { ...base, ...(typeof update === "function" ? update(base) : update) };
}

function liveState<S extends object, A extends object>(
  spec: LiveSpec<S, A>,
  set: Write<S>,
  get: () => S,
): LiveState<S, A> {
  let draft: S | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;
  const current = (): S => draft ?? get();
  const publish = (): void => {
    timer = null;
    const next = draft;
    draft = null;
    if (next !== null) {
      set(next);
    }
  };
  const apply: Write<S> = (update) => {
    if (draft !== null) {
      draft = merged(draft, update);
    }
    set(update);
  };
  const flushMs = spec.flushMs;
  const stage: Write<S> =
    flushMs === undefined
      ? apply
      : (update) => {
          draft = merged(current(), update);
          timer ??= setTimeout(publish, flushMs);
        };
  const reset = (): void => {
    draft = null;
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    set({ ...spec.initial(), ...spec.kept?.(get()) });
  };
  const forgetNodes = spec.forgetNodes;
  return {
    ...spec.initial(),
    ...(spec.actions?.(apply, current) as A),
    observe: (event) => {
      const ending = endingOf(event);
      if (ending !== null && endsOn(spec.lifetime, ending)) {
        reset();
      }
      spec.observe?.(event, stage, current);
    },
    reset,
    forget: (nodes) => {
      if (forgetNodes !== undefined && nodes.length > 0) {
        apply((state) => forgetNodes(state, nodes));
      }
    },
  };
}

export type ByNode<T> = { byNode: Readonly<Record<string, T>> };

export interface Keyed<T> {
  node: string;
  status: T;
}

function byNodeSpec<T, A extends object = object>(
  name: string,
  pick: (event: ServerEvent) => Keyed<T> | null,
  flushMs?: number,
): WorkspaceSpec<ByNode<T>, A> {
  return {
    name,
    lifetime: "workspace",
    ...(flushMs === undefined ? {} : { flushMs }),
    initial: () => ({ byNode: {} }),
    observe: (event, set) => {
      const keyed = pick(event);
      if (keyed !== null) {
        set(putIn(keyed));
      }
    },
    forgetNodes: (state, nodes) => ({ byNode: omitNodes(state.byNode, nodes) }),
  };
}

function putIn<T>({ node, status }: Keyed<T>): (state: ByNode<T>) => ByNode<T> {
  return (state) => ({ byNode: { ...state.byNode, [node]: status } });
}

/** The newest status of each node, as the workspace runs it. */
export function keyedStatusStore<T>(options: {
  name: string;
  pick: (event: ServerEvent) => Keyed<T> | null;
  flushMs?: number;
}): LiveStore<ByNode<T>> {
  return defineLiveStore(byNodeSpec(options.name, options.pick, options.flushMs));
}

/** The newest status of each node, for a status that names its own node. */
export function statusStore<T extends { node: string }>(
  name: string,
  pick: (event: ServerEvent) => T | null,
): LiveStore<ByNode<T>, { put: (status: T) => void }> {
  return defineLiveStore({
    ...byNodeSpec<T, { put: (status: T) => void }>(name, (event) => {
      const status = pick(event);
      return status === null ? null : { node: status.node, status };
    }),
    actions: (set) => ({ put: (status) => set(putIn({ node: status.node, status })) }),
  });
}

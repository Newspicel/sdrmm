import { omitNodes } from "./byNode";
import { defineLiveStore } from "./liveStore";
import type { PositionFix } from "./types";

const HISTORY_CAPACITY = 5_000;

export interface PositionSample extends PositionFix {
  receivedAt: number;
}

export interface PositionState {
  fix: PositionFix | null;
  error: string | null;
  waiting: string | null;
  history: readonly PositionSample[];
}

type Sources = Readonly<Record<string, PositionState>>;

export const usePositionStore = defineLiveStore<{ sources: Sources }, { clear: () => void }>({
  name: "position",
  lifetime: "workspace",
  initial: () => ({ sources: {} }),
  kept: (state) => ({ sources: withoutReadings(state.sources) }),
  observe: (event, set) => {
    if (event.type !== "PositionChanged") {
      return;
    }
    set((state) => {
      const previous = state.sources[event.data.node] ?? {
        fix: null,
        error: null,
        waiting: null,
        history: [],
      };
      const fix = event.data.fix ?? null;
      const history =
        fix === null
          ? previous.history
          : appendSample(previous.history, { ...fix, receivedAt: Date.now() });
      return {
        sources: {
          ...state.sources,
          [event.data.node]: {
            fix,
            error: event.data.error ?? null,
            waiting: event.data.waiting ?? null,
            history,
          },
        },
      };
    });
  },
  forgetNodes: (state, nodes) => ({ sources: omitNodes(state.sources, nodes) }),
  actions: (set) => ({ clear: () => set({ sources: {} }) }),
});

/** Each source with its fix, fault and wait dropped for the server to send again, its trail kept. */
function withoutReadings(sources: Sources): Record<string, PositionState> {
  return Object.fromEntries(
    Object.entries(sources).map(([node, source]) => [
      node,
      { fix: null, error: null, waiting: null, history: source.history },
    ]),
  );
}

function appendSample(
  history: readonly PositionSample[],
  sample: PositionSample,
): readonly PositionSample[] {
  const last = history.at(-1);
  if (
    last !== undefined &&
    last.latitude === sample.latitude &&
    last.longitude === sample.longitude &&
    last.altitude_m === sample.altitude_m
  ) {
    return [...history.slice(0, -1), sample];
  }
  const next = [...history, sample];
  return next.length > HISTORY_CAPACITY ? next.slice(next.length - HISTORY_CAPACITY) : next;
}

export function gridLocator(latitude: number, longitude: number): string {
  const lon = Math.min(359.999_999, Math.max(0, longitude + 180));
  const lat = Math.min(179.999_999, Math.max(0, latitude + 90));
  const lonField = Math.floor(lon / 20);
  const latField = Math.floor(lat / 10);
  const lonSquare = Math.floor((lon % 20) / 2);
  const latSquare = Math.floor(lat % 10);
  const lonSub = Math.floor(((lon % 2) / 2) * 24);
  const latSub = Math.floor((lat % 1) * 24);
  return `${String.fromCharCode(65 + lonField)}${String.fromCharCode(65 + latField)}${lonSquare}${latSquare}${String.fromCharCode(97 + lonSub)}${String.fromCharCode(97 + latSub)}`;
}

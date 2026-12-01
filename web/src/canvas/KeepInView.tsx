import { useReactFlow, useStore, useStoreApi, type Viewport } from "@xyflow/react";
import { useEffect, useLayoutEffect, useRef } from "react";
import { type PlacementRect, sameView, uncovered, useReveal } from "./placement";

type FlowState = Parameters<Parameters<typeof useStore>[0]>[0];
type FlowStore = ReturnType<typeof useStoreApi>;

interface Slide {
  home: Viewport;
  at: Viewport;
}

const added = new Set<string>();

/** Marks a node just added and inspected, so it stays on screen once it has a size and the
 * canvas has narrowed for the inspector. */
export function revealWhenInspected(node: string): void {
  added.add(node);
}

/** Keeps the inspected `node` clear of the inspector. One just added zooms the canvas out to
 * join the view. One picked on the canvas slides out from under the panel, and the canvas goes
 * back when the panel lets go of it, unless the operator moved it meanwhile. Only a newly
 * inspected node or a new pane width moves anything, so a face in use stays put. Renders
 * nothing, so its subscriptions redraw no face. */
export function KeepInView({ node }: { node: string | null }) {
  const reveal = useReveal();
  const flow = useReactFlow();
  const store = useStoreApi();
  const paneWidth = useStore((state) => state.width);
  const paneHeight = useStore((state) => state.height);
  const width = useStore((state) => measured(state, node)?.width);
  const height = useStore((state) => measured(state, node)?.height);
  const slide = useRef<Slide | null>(null);

  useEffect(
    () => () => {
      if (node !== null) {
        added.delete(node);
      }
    },
    [node],
  );

  useLayoutEffect(() => {
    const held = slide.current;
    const now = flow.getViewport();
    const base = held !== null && sameView(now, held.at) ? held.home : now;
    const face = node === null || added.has(node) ? null : faceOf(store.getState(), node);
    const to =
      face === null ? base : uncovered(base, face, shownWidth(store, paneWidth), minZoomOf(store));
    slide.current = to === base ? null : { home: base, at: to };
    if (!sameView(now, to)) {
      void flow.setViewport(to);
    }
  }, [node, paneWidth, flow, store]);

  useEffect(() => {
    if (node === null || !added.has(node) || paneWidth <= 0 || paneHeight <= 0) {
      return;
    }
    const at = store.getState().nodeLookup.get(node)?.internals.positionAbsolute;
    if (at === undefined || width === undefined || height === undefined) {
      return;
    }
    reveal({ x: at.x, y: at.y, w: width, h: height });
  }, [node, paneWidth, paneHeight, width, height, reveal, store]);

  return null;
}

function measured(state: FlowState, id: string | null) {
  return id === null ? undefined : state.nodeLookup.get(id)?.measured;
}

function faceOf(state: FlowState, id: string): PlacementRect | null {
  const held = state.nodeLookup.get(id);
  const size = held?.measured;
  if (held === undefined || size?.width === undefined || size.height === undefined) {
    return null;
  }
  const at = held.internals.positionAbsolute;
  return { x: at.x, y: at.y, w: size.width, h: size.height };
}

/** The pane as laid out now: the store hears of a new width a frame after the inspector opens. */
function shownWidth(store: FlowStore, known: number): number {
  return store.getState().domNode?.getBoundingClientRect().width ?? known;
}

function minZoomOf(store: FlowStore): number {
  return store.getState().minZoom;
}

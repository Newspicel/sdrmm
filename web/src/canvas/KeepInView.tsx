import {
  type NodesStore,
  useNodesStore,
  useReactFlow,
  useReactFlowStoreApi,
  useViewportStore,
} from "@xyflow/react";
import { useEffect, useLayoutEffect } from "react";
import { type PanelSlide, type PlacementRect, sameView, useReveal } from "./placement";

const added = new Set<string>();

/** Marks a node just added and inspected, so it stays on screen once it has a size and the
 * canvas has narrowed for the inspector. */
export function revealWhenInspected(node: string): void {
  added.add(node);
}

/** Keeps the inspected `node` clear of the inspector. One just added zooms the canvas out to
 * join the view. One picked on the canvas slides out from under the panel, and the canvas goes
 * back when the panel lets go of it, unless the operator moved it meanwhile. Only a newly
 * inspected node, its first measure or a new pane width moves anything, so a face in use stays
 * put. Renders nothing, so its subscriptions redraw no face. */
export function KeepInView({ node, slide }: { node: string | null; slide: PanelSlide }) {
  const reveal = useReveal();
  const flow = useReactFlow();
  const { nodesStore, optionsStore } = useReactFlowStoreApi();
  const paneWidth = useViewportStore((state) => state.width);
  const paneHeight = useViewportStore((state) => state.height);
  const width = useNodesStore((state) => measured(state, node)?.width);
  const height = useNodesStore((state) => measured(state, node)?.height);
  const sized = width !== undefined && height !== undefined;

  useEffect(
    () => () => {
      if (node !== null) {
        added.delete(node);
      }
    },
    [node],
  );

  useLayoutEffect(() => {
    const now = flow.getViewport();
    const face =
      node === null || !sized || added.has(node) ? null : faceOf(nodesStore.getState(), node);
    const options = optionsStore.getState();
    const to = slide.settle(now, face, shownWidth(options.domNode, paneWidth), options.minZoom);
    if (!sameView(now, to)) {
      void flow.setViewport(to);
    }
  }, [node, sized, paneWidth, slide, flow, nodesStore, optionsStore]);

  useEffect(() => {
    if (node === null || !added.has(node) || paneWidth <= 0 || paneHeight <= 0) {
      return;
    }
    const at = nodesStore.getState().nodeLookup.get(node)?.internals.positionAbsolute;
    if (at === undefined || width === undefined || height === undefined) {
      return;
    }
    reveal({ x: at.x, y: at.y, w: width, h: height });
  }, [node, paneWidth, paneHeight, width, height, reveal, nodesStore]);

  return null;
}

function measured(state: NodesStore, id: string | null) {
  return id === null ? undefined : state.nodeLookup.get(id)?.measured;
}

function faceOf(state: NodesStore, id: string): PlacementRect | null {
  const held = state.nodeLookup.get(id);
  const size = held?.measured;
  if (held === undefined || size?.width === undefined || size.height === undefined) {
    return null;
  }
  const at = held.internals.positionAbsolute;
  return { x: at.x, y: at.y, w: size.width, h: size.height };
}

/** The pane as laid out now: the store hears of a new width a frame after the inspector opens. */
function shownWidth(pane: HTMLDivElement | null, known: number): number {
  return pane?.getBoundingClientRect().width ?? known;
}

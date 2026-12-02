import {
  type Node,
  type Rect,
  useReactFlow,
  useReactFlowStoreApi,
  type Viewport,
} from "@xyflow/react";
import { useCallback } from "react";
import { uiScale } from "../lib/prefs";
import type { PatchGraph, Position } from "../lib/types";
import { type Faced, naturalSize, nodeSize } from "./graph";

const ASSUMED_HEIGHT = 320;

/// A channel face stacks the whole settings set for its mode, so it stands far taller than the
/// faces that only carry a readout. The widest of them, NFM with its audio chain, measures 589.
const ASSUMED_CHANNEL_HEIGHT = 600;

export function dropSize(of: Faced): { w: number; h: number } {
  const scale = uiScale();
  const drawn = naturalSize(of, scale);
  if (drawn.h !== undefined) {
    return { w: drawn.w, h: drawn.h };
  }
  const kind = typeof of === "string" ? of : of.kind;
  const tall = kind === "channel" ? ASSUMED_CHANNEL_HEIGHT : ASSUMED_HEIGHT;
  return { w: nodeSize(of).w * scale, h: tall * scale };
}

export interface PlacementRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

const SCREEN_GAP = 24;
const VIEW_SLACK = 0.5;

export function useNodePlacement(): (graph: PatchGraph, of: Faced) => Position {
  const flow = useReactFlow();
  const store = useReactFlowStoreApi().viewportStore;
  const reveal = useReveal();

  return useCallback(
    (graph, of) => {
      const { width, height } = store.getState();
      const { zoom } = flow.getViewport();
      const rendered = new Map(flow.getNodes().map((node) => [node.id, node]));
      const occupied = graph.nodes.map((node) => nodeRect(node, rendered.get(node.id)));
      const size = dropSize(of);

      if (width <= 0 || height <= 0 || zoom <= 0) {
        return dropPosition({ x: 0, y: 0, w: 1200, h: 800 }, size, occupied, SCREEN_GAP);
      }
      const gap = SCREEN_GAP / zoom;
      const position = dropPosition(onScreen(flow, store), size, occupied, gap);
      reveal({
        x: position.x - gap,
        y: position.y - gap,
        w: size.w + 2 * gap,
        h: size.h + 2 * gap,
      });
      return position;
    },
    [flow, store, reveal],
  );
}

/** Zooms out just enough that `face`, in flow coordinates, joins what is on screen. */
export function useReveal(): (face: PlacementRect) => void {
  const flow = useReactFlow();
  const store = useReactFlowStoreApi().viewportStore;

  return useCallback(
    (face) => {
      const { width, height } = store.getState();
      if (width <= 0 || height <= 0 || flow.getViewport().zoom <= 0) {
        return;
      }
      const viewport = onScreen(flow, store);
      const rect = { x: face.x, y: face.y, width: face.w, height: face.h };
      if (!encloses(viewport, rect)) {
        void flow.fitBounds(union(viewport, rect), { padding: 0 });
      }
    },
    [flow, store],
  );
}

/** `from`, moved the least that brings `face` back inside a pane narrowed to `width`: a slide
 * left, or a zoom out about the face's top left when it is wider than the pane. */
export function uncovered(
  from: Viewport,
  face: PlacementRect,
  width: number,
  minZoom: number,
): Viewport {
  const left = face.x * from.zoom + from.x;
  const over = left + face.w * from.zoom + SCREEN_GAP - width;
  if (over <= 0) {
    return from;
  }
  if (left - SCREEN_GAP >= over) {
    return { ...from, x: from.x - over };
  }
  const zoom = Math.max(minZoom, Math.min(from.zoom, (width - 2 * SCREEN_GAP) / face.w));
  const top = face.y * from.zoom + from.y;
  return { x: SCREEN_GAP - face.x * zoom, y: top - face.y * zoom, zoom };
}

export function sameView(a: Viewport, b: Viewport): boolean {
  return (
    Math.abs(a.x - b.x) < VIEW_SLACK &&
    Math.abs(a.y - b.y) < VIEW_SLACK &&
    Math.abs(a.zoom - b.zoom) < VIEW_SLACK / 1000
  );
}

/** The canvas's slide out from under the inspector: an offset on top of the view the operator
 * left, which stays theirs and is what gets remembered. */
export class PanelSlide {
  private held: { home: Viewport; at: Viewport } | null = null;

  /** The operator's own view behind `now`: the one slid from, or `now` once they moved it. */
  own(now: Viewport): Viewport {
    return this.held !== null && sameView(now, this.held.at) ? this.held.home : now;
  }

  /** Where the canvas belongs with `face` inspected in a pane `width` wide. No face, no slide. */
  settle(now: Viewport, face: PlacementRect | null, width: number, minZoom: number): Viewport {
    const home = this.own(now);
    const to = face === null ? home : uncovered(home, face, width, minZoom);
    this.held = to === home ? null : { home, at: to };
    return to;
  }
}

function onScreen(
  flow: ReturnType<typeof useReactFlow>,
  store: ReturnType<typeof useReactFlowStoreApi>["viewportStore"],
): PlacementRect {
  const { width, height } = store.getState();
  const { x, y, zoom } = flow.getViewport();
  return { x: -x / zoom, y: -y / zoom, w: width / zoom, h: height / zoom };
}

export function dropPosition(
  viewport: PlacementRect,
  size: { w: number; h: number },
  occupied: readonly PlacementRect[],
  gap = SCREEN_GAP,
): Position {
  const centre = { x: viewport.x + viewport.w / 2, y: viewport.y + viewport.h / 2 };
  return (
    clearPosition(viewport, size, occupied, gap, centre) ??
    clearPosition(widened(viewport, size, occupied, gap), size, occupied, gap, centre) ?? {
      x: viewport.x,
      y: viewport.y,
    }
  );
}

function clearPosition(
  area: PlacementRect,
  size: { w: number; h: number },
  occupied: readonly PlacementRect[],
  gap: number,
  centre: Position,
): Position | undefined {
  const nearby = occupied.filter(
    (rect) =>
      rect.x < area.x + area.w + gap &&
      rect.x + rect.w + gap > area.x &&
      rect.y < area.y + area.h + gap &&
      rect.y + rect.h + gap > area.y,
  );
  const xs = axisCandidates(area.x, area.w, size.w, nearby, "x", "w", gap);
  const ys = axisCandidates(area.y, area.h, size.h, nearby, "y", "h", gap);
  return xs
    .flatMap((x) => ys.map((y) => ({ x, y })))
    .filter((candidate) => nearby.every((rect) => !intersects(candidate, size, rect, gap)))
    .toSorted(
      (a, b) => distance(a, size, centre) - distance(b, size, centre) || a.y - b.y || a.x - b.x,
    )[0];
}

function widened(
  viewport: PlacementRect,
  size: { w: number; h: number },
  occupied: readonly PlacementRect[],
  gap: number,
): PlacementRect {
  const margin = { x: size.w + 2 * gap, y: size.h + 2 * gap };
  const left = Math.min(viewport.x, ...occupied.map((rect) => rect.x)) - margin.x;
  const top = Math.min(viewport.y, ...occupied.map((rect) => rect.y)) - margin.y;
  const right =
    Math.max(viewport.x + viewport.w, ...occupied.map((rect) => rect.x + rect.w)) + margin.x;
  const bottom =
    Math.max(viewport.y + viewport.h, ...occupied.map((rect) => rect.y + rect.h)) + margin.y;
  return { x: left, y: top, w: right - left, h: bottom - top };
}

function encloses(viewport: PlacementRect, face: Rect): boolean {
  return (
    face.x >= viewport.x &&
    face.y >= viewport.y &&
    face.x + face.width <= viewport.x + viewport.w &&
    face.y + face.height <= viewport.y + viewport.h
  );
}

function union(viewport: PlacementRect, face: Rect): Rect {
  const x = Math.min(viewport.x, face.x);
  const y = Math.min(viewport.y, face.y);
  return {
    x,
    y,
    width: Math.max(viewport.x + viewport.w, face.x + face.width) - x,
    height: Math.max(viewport.y + viewport.h, face.y + face.height) - y,
  };
}

function nodeRect(node: PatchGraph["nodes"][number], rendered: Node | undefined): PlacementRect {
  const measured = measuredSize(rendered);
  const natural = dropSize(node);
  const stored = node.size;
  return {
    x: rendered?.position.x ?? node.position.x,
    y: rendered?.position.y ?? node.position.y,
    w: measured?.w ?? stored?.w ?? natural.w,
    h: measured?.h ?? stored?.h ?? natural.h,
  };
}

function measuredSize(node: Node | undefined): { w: number; h: number } | undefined {
  const w = node?.measured?.width ?? node?.width;
  const h = node?.measured?.height ?? node?.height;
  return w == null || h == null ? undefined : { w, h };
}

function axisCandidates(
  start: number,
  span: number,
  size: number,
  occupied: readonly PlacementRect[],
  position: "x" | "y",
  extent: "w" | "h",
  gap: number,
): number[] {
  const inset = Math.min(gap, Math.max(0, (span - size) / 2));
  const min = start + inset;
  const end = start + span - size - inset;
  const max = Math.max(min, end);
  const clamp = (value: number) => Math.min(Math.max(value, min), max);
  const values = [start + (span - size) / 2, min, max];
  for (const rect of occupied) {
    values.push(rect[position], rect[position] - size - gap, rect[position] + rect[extent] + gap);
  }
  return [...new Set(values.map(clamp))];
}

function intersects(
  position: Position,
  size: { w: number; h: number },
  rect: PlacementRect,
  gap: number,
): boolean {
  return (
    position.x < rect.x + rect.w + gap &&
    position.x + size.w + gap > rect.x &&
    position.y < rect.y + rect.h + gap &&
    position.y + size.h + gap > rect.y
  );
}

function distance(position: Position, size: { w: number; h: number }, centre: Position): number {
  const dx = position.x + size.w / 2 - centre.x;
  const dy = position.y + size.h / 2 - centre.y;
  return dx * dx + dy * dy;
}

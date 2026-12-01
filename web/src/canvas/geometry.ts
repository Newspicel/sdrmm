import type { PatchGraph, PatchNode, Position, Size } from "../lib/types";
import { isResizable, naturalSize, nodeOf } from "./graph";

export interface Geometry {
  position: Position;
  size: Size | null;
}

export interface Placed {
  id: string;
  position: Position;
  width?: number | null;
  height?: number | null;
}

function geometryOf(placed: Placed, node: PatchNode, scale: number): Geometry {
  const natural = naturalSize(node, scale);
  const { width: w, height: h } = placed;
  const resized =
    isResizable(node) && w != null && h != null && (w !== natural.w || h !== natural.h);
  return {
    position: { x: placed.position.x, y: placed.position.y },
    size: resized ? { w, h } : null,
  };
}

function sameGeometry(node: PatchNode, geometry: Geometry): boolean {
  const size = node.size ?? null;
  return (
    node.position.x === geometry.position.x &&
    node.position.y === geometry.position.y &&
    size?.w === geometry.size?.w &&
    size?.h === geometry.size?.h
  );
}

/**
 * Nodes among `only` whose place or size changed. A size equal to the face's own at `scale` is
 * no resize. `only` keeps out a node a peer is still dragging.
 */
export function movedGeometry(
  placed: readonly Placed[],
  graph: PatchGraph,
  scale: number,
  only: ReadonlySet<string>,
): ReadonlyMap<string, Geometry> {
  const moved = new Map<string, Geometry>();
  for (const held of placed) {
    const node = only.has(held.id) ? nodeOf(graph, held.id) : undefined;
    if (node === undefined) {
      continue;
    }
    const geometry = geometryOf(held, node, scale);
    if (!sameGeometry(node, geometry)) {
      moved.set(held.id, geometry);
    }
  }
  return moved;
}

export function withGeometry(graph: PatchGraph, moved: ReadonlyMap<string, Geometry>): PatchGraph {
  return {
    ...graph,
    nodes: graph.nodes.map((node) => {
      const geometry = moved.get(node.id);
      if (geometry === undefined) {
        return node;
      }
      const { size: _dropped, ...rest } = node;
      return {
        ...rest,
        position: geometry.position,
        ...(geometry.size === null ? {} : { size: geometry.size }),
      };
    }),
  };
}

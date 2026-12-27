import { catalogProcessor, catalogType } from "../lib/catalog";
import { deepEqual } from "../lib/deepEqual";
import { randomHex } from "../lib/hex";
import { MAX_STREAMS } from "../lib/limits";
import type {
  Capabilities,
  ChannelDescriptor,
  DeviceSet,
  EncoderDescriptor,
  Face,
  NodeKind,
  NodeTypeInfo,
  PatchCatalog,
  PatchEdge,
  PatchGraph,
  PatchNode,
  PortDirection,
  PortRef,
  PortSpec,
  RackLayout,
  ResolvedPatch,
  ResolvedPort,
} from "../lib/types";

export interface GraphContext {
  catalog: PatchCatalog;
  channelTypes: readonly ChannelDescriptor[];
  encoderTypes?: readonly EncoderDescriptor[];
  resolved?: ResolvedPatch | null;
  bound?: ReadonlyMap<string, DeviceSet>;
}

export function nodeOf(graph: PatchGraph, id: string): PatchNode | undefined {
  return graph.nodes.find((node) => node.id === id);
}

export function portLabel(name: string, siblings: readonly PortSpec[]): string {
  const numbered = `${name}2`;
  return siblings.some((port) => port.name === numbered) ? `${name}1` : name;
}

export function echoesWire(graph: PatchGraph, node: string, port: PortSpec): boolean {
  return (
    port.direction === "in" &&
    (graph.edges ?? []).some(
      (edge) => edge.to.node === node && edge.to.port === port.name && edge.from.port === port.name,
    )
  );
}

export function streamLabel(base: string, index: number, streams: number): string {
  return `${base}${streams > 1 || index > 0 ? index + 1 : ""}`;
}

export function rxStreamCount(capabilities: Capabilities | undefined): number {
  return clampStreams(capabilities?.rx_streams);
}

function clampStreams(declared: number | undefined, floor = 1): number {
  return Math.min(Math.max(declared ?? floor, floor), MAX_STREAMS);
}

const ID_BYTES = 4;

export function nodeIds(graph: PatchGraph): Set<string> {
  return new Set(graph.nodes.map((node) => node.id));
}

export function newNodeId(kind: NodeKind, taken: ReadonlySet<string>): string {
  let id = `${kind}:${randomHex(ID_BYTES)}`;
  while (taken.has(id)) {
    id = `${kind}:${randomHex(ID_BYTES)}`;
  }
  return id;
}

export function descriptorOf(
  context: GraphContext,
  node: PatchNode,
): ChannelDescriptor | undefined {
  return node.kind === "channel"
    ? context.channelTypes.find((type) => type.type_id === node.data.channel_type)
    : undefined;
}

export function nodePorts(context: GraphContext, node: PatchNode): PortSpec[] {
  const resolved = context.resolved?.nodes.find((candidate) => candidate.id === node.id);
  return resolved === undefined || resolved.kind !== node.kind
    ? catalogPorts(context, node)
    : resolved.ports.map(specOf);
}

function specOf({
  feeds: _feeds,
  reaches: _reaches,
  ignored: _ignored,
  kept: _kept,
  ...spec
}: ResolvedPort): PortSpec {
  return spec;
}

export function catalogPorts(context: GraphContext, node: PatchNode): PortSpec[] {
  return declaredPorts(context, node).map((port) => ({ ...port, repeat: "once" as const }));
}

/** The ports a node's kind, or the type it picks, declares, each repeat still unexpanded. */
export function declaredPorts(context: GraphContext, node: PatchNode): PortSpec[] {
  const entry = context.catalog.nodes.find((type) => type.kind === node.kind);
  return pickedPorts(context, node) ?? entry?.ports ?? [];
}

/** The ports of the decoder or processor a node runs, when it picks one. */
function pickedPorts(context: GraphContext, node: PatchNode): PortSpec[] | undefined {
  if (node.kind === "channel") {
    return descriptorOf(context, node)?.ports ?? [];
  }
  if (node.kind === "processor") {
    const typeId = node.data?.processor_type ?? "";
    return context.catalog.processors?.find((type) => type.type_id === typeId)?.resolved_ports;
  }
  return undefined;
}

export function portOf(
  context: GraphContext,
  graph: PatchGraph,
  reference: PortRef,
  direction?: PortDirection,
): PortSpec | undefined {
  const node = nodeOf(graph, reference.node);
  return node === undefined
    ? undefined
    : nodePorts(context, node).find(
        (port) =>
          port.name === reference.port && (direction === undefined || port.direction === direction),
      );
}

export function handleSignature(ports: readonly PortSpec[]): string {
  return ports.map((port) => `${port.direction}:${port.name}`).join(",");
}

export function edgeKey(edge: PatchEdge): string {
  return `${edge.from.node}.${edge.from.port}->${edge.to.node}.${edge.to.port}`;
}

export interface NodeSize {
  w: number;
  h?: number;
}

export const FIT_MIN_W = 280;

const DIAL_MIN_W = 320;

export function nodeType(kind: NodeKind): NodeTypeInfo | undefined {
  return catalogType(kind);
}

export function opensDevice(kind: NodeKind): boolean {
  return nodeType(kind)?.role.role === "opens_radio";
}

/** A node kind, or a node whose picked processor may bring a face of its own. */
export type Faced = NodeKind | PatchNode;

export function faceOf(of: Faced): Face {
  if (typeof of !== "string" && of.kind === "processor") {
    const face = catalogProcessor(of.data?.processor_type ?? "")?.face;
    if (face !== undefined) {
      return face;
    }
  }
  return nodeType(typeof of === "string" ? of : of.kind)?.face ?? { width: FIT_MIN_W };
}

export function nodeSize(of: Faced): NodeSize {
  const face = faceOf(of);
  return face.height == null ? { w: fixedWidth(face) } : { w: face.width, h: face.height };
}

function fixedWidth(face: Face): number {
  return Math.max(face.dial === true ? DIAL_MIN_W : FIT_MIN_W, face.width);
}

/** A face's size on screen while nobody resized it: its design size grown with the font size. */
export function naturalSize(of: Faced, scale: number): NodeSize {
  const { w, h } = nodeSize(of);
  return h === undefined
    ? { w: Math.round(w * scale) }
    : { w: Math.round(w * scale), h: Math.round(h * scale) };
}

export function isResizable(of: Faced): boolean {
  return faceOf(of).height != null;
}

export const HEADER_PX = 26;
export const PORT_STEP_PX = 22;
export const PORT_TOP_PX = HEADER_PX + PORT_STEP_PX / 2;

export function nodeMinSize(of: Faced, ports: readonly PortSpec[]): { w: number; h: number } {
  const face = faceOf(of);
  const base =
    face.min == null ? { w: nodeSize(of).w, h: 0 } : { w: face.min.width, h: face.min.height };
  const deepest = Math.max(
    ports.filter((port) => port.direction === "in").length,
    ports.filter((port) => port.direction === "out").length,
  );
  return { w: base.w, h: Math.max(base.h, PORT_TOP_PX + PORT_STEP_PX * deepest) };
}

export function addNode(graph: PatchGraph, node: PatchNode): PatchGraph {
  if (graph.nodes.some((drawn) => drawn.id === node.id)) {
    throw new Error(`duplicate node id ${node.id}`);
  }
  return { ...graph, nodes: [...graph.nodes, node] };
}

export function removeNode(graph: PatchGraph, id: string): PatchGraph {
  return {
    nodes: graph.nodes.filter((node) => node.id !== id),
    edges: (graph.edges ?? []).filter((edge) => edge.from.node !== id && edge.to.node !== id),
  };
}

export function addEdge(graph: PatchGraph, edge: PatchEdge): PatchGraph {
  return { ...graph, edges: [...(graph.edges ?? []), edge] };
}

export function removeEdge(graph: PatchGraph, key: string): PatchGraph {
  return dropEdges(graph, (edge) => edgeKey(edge) === key);
}

export function dropEdges(graph: PatchGraph, drop: (edge: PatchEdge) => boolean): PatchGraph {
  return { ...graph, edges: (graph.edges ?? []).filter((edge) => !drop(edge)) };
}

export function countEdges(graph: PatchGraph, matches: (edge: PatchEdge) => boolean): number {
  return (graph.edges ?? []).filter(matches).length;
}

export function patchNode(
  graph: PatchGraph,
  id: string,
  edit: (node: PatchNode) => PatchNode,
): PatchGraph {
  return {
    ...graph,
    nodes: graph.nodes.map((node) => (node.id === id ? edit(node) : node)),
  };
}

export function sameGraph(a: PatchGraph, b: PatchGraph): boolean {
  return deepEqual(a, b);
}

export const RACK_COLS = 12;
export const RACK_ROWS = 8;
export const RACK_DEFAULT = { w: 6, h: 4 } as const;
/** The smallest cell a pinned face shrinks to when the rack fills up. */
export const RACK_PIN_MIN = { w: 3, h: 2 } as const;

export interface RackCell {
  x: number;
  y: number;
  w: number;
  h: number;
}

export type RackEdge = "n" | "e" | "s" | "w";

export function isPinned(rack: RackLayout, node: string): boolean {
  return (rack.slots ?? []).some((slot) => slot.node === node);
}

/** Pins into the largest free cell up to the default size, or returns `rack` itself when full. */
export function pin(rack: RackLayout, node: string): RackLayout {
  if (isPinned(rack, node)) {
    return rack;
  }
  const slots = rack.slots ?? [];
  for (const size of PIN_SIZES) {
    const cell = freeCell(slots, size);
    if (cell !== null) {
      return { slots: [...slots, { node, ...cell }] };
    }
  }
  return rack;
}

type RackSize = Pick<RackCell, "w" | "h">;

const PIN_SIZES = pinSizes();

function pinSizes(): RackSize[] {
  const sizes: RackSize[] = [];
  for (let w: number = RACK_DEFAULT.w; w >= RACK_PIN_MIN.w; w--) {
    for (let h: number = RACK_DEFAULT.h; h >= RACK_PIN_MIN.h; h--) {
      sizes.push({ w, h });
    }
  }
  return sizes.toSorted((a, b) => b.w * b.h - a.w * a.h);
}

function freeCell(slots: readonly RackCell[], { w, h }: RackSize): RackCell | null {
  for (let y = 0; y + h <= RACK_ROWS; y++) {
    for (let x = 0; x + w <= RACK_COLS; x++) {
      const cell = { x, y, w, h };
      if (!slots.some((slot) => overlaps(slot, cell))) {
        return cell;
      }
    }
  }
  return null;
}

export function unpin(rack: RackLayout, node: string): RackLayout {
  return { slots: (rack.slots ?? []).filter((slot) => slot.node !== node) };
}

export function placeSlot(rack: RackLayout, node: string, cell: RackCell): RackLayout {
  const slots = rack.slots ?? [];
  if (!inside(cell) || !slots.every((slot) => slot.node === node || !overlaps(slot, cell))) {
    return rack;
  }
  return { slots: slots.map((slot) => (slot.node === node ? { node, ...cell } : slot)) };
}

export function moveSlot(rack: RackLayout, node: string, to: { x: number; y: number }): RackLayout {
  const slots = rack.slots ?? [];
  const from = slots.find((slot) => slot.node === node);
  if (from === undefined) {
    return rack;
  }
  const cell = { x: to.x, y: to.y, w: from.w, h: from.h };
  if (!inside(cell)) {
    return rack;
  }
  const hit = slots.filter((slot) => slot.node !== node && overlaps(slot, cell));
  if (hit.length === 0) {
    return { slots: slots.map((slot) => (slot.node === node ? { node, ...cell } : slot)) };
  }
  const other = hit.length === 1 ? hit[0] : undefined;
  if (other === undefined) {
    return rack;
  }
  return {
    slots: slots.map((slot) => {
      if (slot.node === node) {
        return { node, x: other.x, y: other.y, w: other.w, h: other.h };
      }
      return slot.node === other.node
        ? { node: other.node, x: from.x, y: from.y, w: from.w, h: from.h }
        : slot;
    }),
  };
}

export function resizeSlot(
  rack: RackLayout,
  node: string,
  edge: RackEdge,
  cells: number,
): RackLayout {
  const slots = rack.slots ?? [];
  const slot = slots.find((candidate) => candidate.node === node);
  if (slot === undefined || cells === 0) {
    return rack;
  }
  const pushed = new Set(
    slots.filter((other) => other.node !== node && abuts(slot, other, edge)).map((o) => o.node),
  );
  const next = slots.map((candidate) => {
    if (candidate.node === node) {
      return { node, ...moveEdge(candidate, edge, cells) };
    }
    return pushed.has(candidate.node)
      ? { node: candidate.node, ...moveEdge(candidate, OPPOSITE[edge], cells) }
      : candidate;
  });
  const legal = next.every(
    (cell, index) =>
      inside(cell) && next.every((other, at) => at === index || !overlaps(cell, other)),
  );
  return legal ? { slots: next } : rack;
}

export function slotRoom(
  rack: RackLayout,
  node: string,
  edge: RackEdge,
): { min: number; max: number } {
  const slots = rack.slots ?? [];
  const slot = slots.find((candidate) => candidate.node === node);
  if (slot === undefined) {
    return { min: 0, max: 0 };
  }
  const rooms = [
    edgeRoom(slot, edge),
    ...slots
      .filter((other) => other.node !== node && abuts(slot, other, edge))
      .map((other) => edgeRoom(other, OPPOSITE[edge])),
  ];
  return {
    min: noNegativeZero(Math.max(...rooms.map((room) => room.min))),
    max: noNegativeZero(Math.min(...rooms.map((room) => room.max))),
  };
}

function noNegativeZero(value: number): number {
  return value === 0 ? 0 : value;
}

export function clampCells(room: { min: number; max: number }, cells: number): number {
  return Math.min(Math.max(cells, room.min), Math.max(room.max, room.min));
}

/// Moves an edge as far toward `cells` as the grid and the pushed neighbours allow, so a drag
/// past a blocker stops at it instead of snapping back.
export function dragEdge(
  rack: RackLayout,
  node: string,
  edge: RackEdge,
  cells: number,
): RackLayout {
  for (
    let step = clampCells(slotRoom(rack, node, edge), cells);
    step !== 0;
    step -= Math.sign(step)
  ) {
    const next = resizeSlot(rack, node, edge, step);
    if (next !== rack) {
      return next;
    }
  }
  return rack;
}

/// Resizes from the bottom right corner to the legal size nearest the one asked for.
export function dragCorner(
  rack: RackLayout,
  node: string,
  size: { w: number; h: number },
): RackLayout {
  const slot = (rack.slots ?? []).find((candidate) => candidate.node === node);
  if (slot === undefined) {
    return rack;
  }
  let best = rack;
  let bestMiss = Number.POSITIVE_INFINITY;
  for (let w = size.w; w >= 1; w--) {
    for (let h = size.h; h >= 1; h--) {
      const miss = size.w - w + (size.h - h);
      const next = miss < bestMiss ? placeSlot(rack, node, { x: slot.x, y: slot.y, w, h }) : rack;
      if (next !== rack) {
        best = next;
        bestMiss = miss;
      }
    }
  }
  return best;
}

export function pruneRack(rack: RackLayout, graph: PatchGraph): RackLayout {
  const known = new Set(graph.nodes.map((node) => node.id));
  const kept = (rack.slots ?? []).filter((slot) => known.has(slot.node));
  if (kept.length === (rack.slots ?? []).length && kept.every((slot) => inside(slot))) {
    return rack;
  }
  let placed: RackLayout = { slots: kept.filter((slot) => inside(slot)) };
  for (const slot of kept) {
    if (!inside(slot)) {
      placed = pin(placed, slot.node);
    }
  }
  return placed;
}

function inside(cell: RackCell): boolean {
  return (
    cell.w >= 1 &&
    cell.h >= 1 &&
    cell.x >= 0 &&
    cell.y >= 0 &&
    cell.x + cell.w <= RACK_COLS &&
    cell.y + cell.h <= RACK_ROWS
  );
}

const OPPOSITE: Record<RackEdge, RackEdge> = { n: "s", e: "w", s: "n", w: "e" };

function edgeRoom(cell: RackCell, edge: RackEdge): { min: number; max: number } {
  switch (edge) {
    case "n":
      return { min: -cell.y, max: cell.h - 1 };
    case "s":
      return { min: 1 - cell.h, max: RACK_ROWS - cell.y - cell.h };
    case "w":
      return { min: -cell.x, max: cell.w - 1 };
    case "e":
      return { min: 1 - cell.w, max: RACK_COLS - cell.x - cell.w };
  }
}

function moveEdge(cell: RackCell, edge: RackEdge, cells: number): RackCell {
  switch (edge) {
    case "n":
      return { ...cell, y: cell.y + cells, h: cell.h - cells };
    case "s":
      return { ...cell, h: cell.h + cells };
    case "w":
      return { ...cell, x: cell.x + cells, w: cell.w - cells };
    case "e":
      return { ...cell, w: cell.w + cells };
  }
}

function abuts(cell: RackCell, other: RackCell, edge: RackEdge): boolean {
  const spansX = other.x < cell.x + cell.w && cell.x < other.x + other.w;
  const spansY = other.y < cell.y + cell.h && cell.y < other.y + other.h;
  switch (edge) {
    case "n":
      return spansX && other.y + other.h === cell.y;
    case "s":
      return spansX && other.y === cell.y + cell.h;
    case "w":
      return spansY && other.x + other.w === cell.x;
    case "e":
      return spansY && other.x === cell.x + cell.w;
  }
}

function overlaps(a: RackCell, b: RackCell): boolean {
  return a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
}

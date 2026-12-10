import type {
  DeviceSet,
  EventFilterNode,
  LessonCheck,
  NodeKind,
  PatchGraph,
  PatchNode,
  RackLayout,
} from "../../lib/types";
import { countEdges } from "../graph";
import { filterMode, ruleCount } from "../nodes/eventFilter";
import type { View } from "../WorkspaceBar";

export interface LessonEvalState {
  readonly graph: PatchGraph;
  readonly rack: RackLayout;
  readonly view: View;
  readonly inspected: string | null;
  readonly devices: ReadonlyMap<string, DeviceSet>;
  readonly speakerListening: boolean;
}

function matchesNode(node: PatchNode, kind: NodeKind, channelType?: string | null): boolean {
  if (node.kind !== kind) {
    return false;
  }
  if (channelType !== undefined && channelType !== null) {
    return node.kind === "channel" && node.data.channel_type === channelType;
  }
  return true;
}

function matchesFilterRule(
  filter: EventFilterNode,
  check: Extract<LessonCheck, { kind: "event_filter_rule" }>,
): boolean {
  if (check.mode !== undefined && check.mode !== null && filterMode(filter) !== check.mode) {
    return false;
  }
  if (check.has_kind !== undefined && check.has_kind !== null) {
    if (!(filter.kinds ?? []).includes(check.has_kind)) {
      return false;
    }
  }
  if (check.has_position !== undefined && check.has_position !== null) {
    if (filter.has_position !== check.has_position) {
      return false;
    }
  }
  if (check.has_contains !== undefined && check.has_contains !== null) {
    const hasText = (filter.contains ?? "").trim().length > 0;
    if (hasText !== check.has_contains) {
      return false;
    }
  }
  if (check.min_rules !== undefined && check.min_rules !== null) {
    const total = ruleCount(filter) + ((filter.kinds ?? []).length > 0 ? 1 : 0);
    if (total < check.min_rules) {
      return false;
    }
  }
  return true;
}

export function evaluateCheck(check: LessonCheck, state: LessonEvalState): boolean {
  const nodesById = new Map(state.graph.nodes.map((node) => [node.id, node]));

  switch (check.kind) {
    case "has_node": {
      const count = state.graph.nodes.filter((node) =>
        matchesNode(node, check.node_kind, check.channel_type),
      ).length;
      return count >= (check.min_count ?? 1);
    }
    case "has_edge": {
      const count = countEdges(state.graph, (edge) => {
        if (edge.from.port !== check.from_port || edge.to.port !== check.to_port) {
          return false;
        }
        const from = nodesById.get(edge.from.node);
        const to = nodesById.get(edge.to.node);
        return (
          from !== undefined &&
          to !== undefined &&
          matchesNode(from, check.from_kind, check.from_channel_type) &&
          matchesNode(to, check.to_kind, check.to_channel_type)
        );
      });
      return count >= (check.min_count ?? 1);
    }
    case "event_filter_rule":
      return state.graph.nodes.some(
        (node) => node.kind === "event_filter" && matchesFilterRule(node.data ?? {}, check),
      );
    case "pinned_in_rack": {
      const slots = state.rack.slots ?? [];
      const count = slots.filter((slot) => {
        const node = nodesById.get(slot.node);
        if (node === undefined) {
          return false;
        }
        return check.node_kind === undefined || check.node_kind === null
          ? true
          : node.kind === check.node_kind;
      }).length;
      return count >= (check.min_count ?? 1);
    }
    case "view_is":
      return state.view === check.view;
    case "inspecting": {
      if (state.inspected === null) {
        return false;
      }
      if (check.node_kind === undefined || check.node_kind === null) {
        return nodesById.has(state.inspected);
      }
      return nodesById.get(state.inspected)?.kind === check.node_kind;
    }
    case "device_tuning":
      for (const device of state.devices.values()) {
        if ((device.settings.tuning ?? "auto") === check.tuning) {
          return true;
        }
      }
      return false;
    case "speaker_listening":
      return state.speakerListening;
  }
}

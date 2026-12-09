import { describe, expect, it } from "vitest";
import type { DeviceSet, EventFilterNode, PatchGraph, PatchNode } from "../../lib/types";
import { evaluateCheck, type LessonEvalState } from "./evaluate";

function state(partial: Partial<LessonEvalState> = {}): LessonEvalState {
  return {
    graph: { nodes: [], edges: [] },
    rack: { slots: [] },
    view: "patch",
    inspected: null,
    devices: new Map(),
    speakerListening: false,
    ...partial,
  };
}

function deviceNode(id: string): PatchNode {
  return { id, kind: "device", data: {}, position: { x: 0, y: 0 } };
}

function channelNode(id: string, channelType: string): PatchNode {
  return {
    id,
    kind: "channel",
    data: { channel_type: channelType },
    position: { x: 0, y: 0 },
  };
}

function filterNode(id: string, data: EventFilterNode = {}): PatchNode {
  return { id, kind: "event_filter", data, position: { x: 0, y: 0 } };
}

describe("evaluateCheck", () => {
  it("checks nodes by kind, channel type and minimum count", () => {
    const graph: PatchGraph = {
      nodes: [channelNode("c1", "wfm"), channelNode("c2", "nfm")],
      edges: [],
    };
    expect(
      evaluateCheck(
        { kind: "has_node", node_kind: "channel", channel_type: "wfm", min_count: 1 },
        state({ graph }),
      ),
    ).toBe(true);
    expect(
      evaluateCheck(
        { kind: "has_node", node_kind: "channel", channel_type: "am", min_count: 1 },
        state({ graph }),
      ),
    ).toBe(false);
    expect(
      evaluateCheck({ kind: "has_node", node_kind: "channel", min_count: 2 }, state({ graph })),
    ).toBe(true);
  });

  it("checks edges by endpoints, ports and minimum count", () => {
    const graph: PatchGraph = {
      nodes: [deviceNode("d"), channelNode("c1", "wfm"), channelNode("c2", "nfm")],
      edges: [
        { from: { node: "d", port: "iq" }, to: { node: "c1", port: "iq" } },
        { from: { node: "d", port: "iq" }, to: { node: "c2", port: "iq" } },
      ],
    };
    expect(
      evaluateCheck(
        {
          kind: "has_edge",
          from_kind: "device",
          from_port: "iq",
          to_kind: "channel",
          to_port: "iq",
          min_count: 2,
        },
        state({ graph }),
      ),
    ).toBe(true);
    expect(
      evaluateCheck(
        {
          kind: "has_edge",
          from_kind: "device",
          from_port: "iq",
          to_kind: "channel",
          to_port: "iq",
          to_channel_type: "am",
          min_count: 1,
        },
        state({ graph }),
      ),
    ).toBe(false);
  });

  it("checks event filter rules including mode, position and rule count", () => {
    const keepPos: PatchGraph = {
      nodes: [filterNode("f", { mode: "keep", has_position: true })],
      edges: [],
    };
    expect(
      evaluateCheck({ kind: "event_filter_rule", has_position: true }, state({ graph: keepPos })),
    ).toBe(true);
    expect(
      evaluateCheck(
        { kind: "event_filter_rule", mode: "drop", min_rules: 1 },
        state({ graph: keepPos }),
      ),
    ).toBe(false);

    const dropPos: PatchGraph = {
      nodes: [filterNode("f", { mode: "drop", has_position: true })],
      edges: [],
    };
    expect(
      evaluateCheck(
        { kind: "event_filter_rule", mode: "drop", min_rules: 1 },
        state({ graph: dropPos }),
      ),
    ).toBe(true);
  });

  it("checks rack pins, view, inspector, device tuning and speaker listening", () => {
    const graph: PatchGraph = { nodes: [deviceNode("d"), filterNode("f")], edges: [] };
    const rack = { slots: [{ node: "d", x: 0, y: 0, w: 4, h: 4 }] };
    const devices = new Map<string, DeviceSet>([
      ["d", { settings: { tuning: "auto" } } as unknown as DeviceSet],
    ]);

    expect(evaluateCheck({ kind: "pinned_in_rack", min_count: 1 }, state({ graph, rack }))).toBe(
      true,
    );
    expect(evaluateCheck({ kind: "view_is", view: "rack" }, state({ view: "rack" }))).toBe(true);
    expect(
      evaluateCheck(
        { kind: "inspecting", node_kind: "event_filter" },
        state({ graph, inspected: "f" }),
      ),
    ).toBe(true);
    expect(evaluateCheck({ kind: "device_tuning", tuning: "auto" }, state({ devices }))).toBe(true);
    expect(evaluateCheck({ kind: "speaker_listening" }, state({ speakerListening: true }))).toBe(
      true,
    );
  });
});

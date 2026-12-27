import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RackLayout, WorkspaceSnapshot } from "../lib/types";
import { pin } from "./graph";
import { RACK_FULL, togglePin } from "./rackPin";

const pushToast = vi.hoisted(() => vi.fn());
vi.mock("../lib/toasts", () => ({ pushToast }));

function toggled(rack: RackLayout, node: string): RackLayout | undefined {
  let snapshot: WorkspaceSnapshot = { version: 1, graph: { nodes: [], edges: [] }, rack };
  togglePin(rack, node, (change) => {
    snapshot = change(snapshot);
  });
  return snapshot.rack;
}

beforeEach(() => pushToast.mockReset());

describe("togglePin", () => {
  it("pins a face, then takes it off", () => {
    const pinned = toggled({}, "a");
    expect(pinned?.slots?.map((slot) => slot.node)).toEqual(["a"]);
    expect(toggled(pinned ?? {}, "a")?.slots).toEqual([]);
    expect(pushToast).not.toHaveBeenCalled();
  });

  it("says when the rack is full", () => {
    const full = ["a", "b", "c", "d"].reduce(pin, { slots: [] });
    expect(toggled(full, "e")).toBe(full);
    expect(pushToast).toHaveBeenCalledExactlyOnceWith(RACK_FULL, "info");
  });
});

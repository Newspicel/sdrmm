import type { QueryClient } from "@tanstack/react-query";
import { afterEach, describe, expect, it } from "vitest";
import { renderHook, testQueryClient, withQueries } from "../test/dom";
import { arrayStatus, placed } from "../test/fixtures";
import { FUSION_KEY, STATE_KEY, SURVEY_KEY } from "./api";
import { useArrayStore } from "./arrays";
import { liveStores } from "./liveStore";
import { useRefusalStore } from "./refusals";
import type { ArrayStatus, PatchNode } from "./types";
import { useNodeStateSync } from "./useNodeStateSync";

interface Props {
  workspace: number | null;
  nodes: readonly PatchNode[];
  arrays?: readonly ArrayStatus[];
}

const GONE = placed("gone", { kind: "scope" });
const KEPT = placed("kept", { kind: "scope" });
const NODE_STATE = [
  [...FUSION_KEY, "tri"],
  [...SURVEY_KEY, "survey"],
] as const;

function sync(props: Props, client: QueryClient = testQueryClient()) {
  return renderHook(
    ({ workspace, nodes, arrays }: Props) => useNodeStateSync(workspace, nodes, arrays),
    props,
    (ui) => withQueries(ui, client),
  );
}

function read(): QueryClient {
  const client = testQueryClient();
  for (const key of [...NODE_STATE, STATE_KEY]) {
    client.setQueryData(key, {});
  }
  return client;
}

function stale(client: QueryClient, key: readonly unknown[]): boolean | undefined {
  return client.getQueryState(key)?.isInvalidated;
}

function refuse(...nodes: string[]): void {
  for (const node of nodes) {
    useRefusalStore.getState().flag(node, "Calibrate failed", "action");
  }
}

function refused(): string[] {
  return Object.keys(useRefusalStore.getState().byNode);
}

afterEach(() => {
  for (const { store } of liveStores()) {
    store.getState().reset();
  }
});

describe("useNodeStateSync", () => {
  it("shows the arrays the state read names", async () => {
    const hook = await sync({ workspace: 3, nodes: [], arrays: [arrayStatus("north")] });
    expect(Object.keys(useArrayStore.getState().byNode)).toEqual(["north"]);
    await hook.rerender({ workspace: 3, nodes: [], arrays: [arrayStatus("south")] });
    expect(Object.keys(useArrayStore.getState().byNode)).toEqual(["south"]);
  });

  it("reads node state again only when one workspace gives way to another", async () => {
    const client = read();
    const hook = await sync({ workspace: null, nodes: [] }, client);
    await hook.rerender({ workspace: 3, nodes: [] });
    await hook.rerender({ workspace: null, nodes: [] });
    await hook.rerender({ workspace: 3, nodes: [] });
    expect(NODE_STATE.map((key) => stale(client, key))).toEqual([false, false]);
    await hook.rerender({ workspace: null, nodes: [] });
    await hook.rerender({ workspace: 4, nodes: [] });
    expect(NODE_STATE.map((key) => stale(client, key))).toEqual([true, true]);
    expect(stale(client, STATE_KEY)).toBe(false);
  });

  it("forgets the nodes that left the graph", async () => {
    const hook = await sync({ workspace: 3, nodes: [GONE, KEPT] });
    refuse("gone", "kept");
    await hook.rerender({ workspace: 3, nodes: [KEPT] });
    expect(refused()).toEqual(["kept"]);
  });

  it("leaves node state to the switch while the next workspace loads", async () => {
    const hook = await sync({ workspace: 3, nodes: [KEPT] });
    refuse("kept");
    await hook.rerender({ workspace: null, nodes: [] });
    await hook.rerender({ workspace: 4, nodes: [] });
    expect(refused()).toEqual(["kept"]);
    await hook.rerender({ workspace: 4, nodes: [GONE] });
    refuse("gone");
    await hook.rerender({ workspace: 4, nodes: [] });
    expect(refused()).toEqual(["kept"]);
  });
});

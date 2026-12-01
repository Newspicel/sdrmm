import type { QueryClient } from "@tanstack/react-query";
import { describe, expect, it } from "vitest";
import { renderHook, testQueryClient, update, waitFor, withQueries } from "../test/dom";
import { deferred, fakeServer } from "../test/fakeServer";
import { deviceSet } from "../test/fixtures";
import { RESOLVED_KEY, STATE_KEY } from "./api";
import type { DeviceSettings, StateSnapshot } from "./types";
import { useDevicePatch } from "./useDevicePatch";

const PATCH = "PATCH /api/workspaces/active/nodes/radio1/device";
const DONE = () => new Response(null, { status: 204 });

function state(settings: DeviceSettings): StateSnapshot {
  return { device_sets: [deviceSet({ id: 1, settings })] } as unknown as StateSnapshot;
}

function radioAt(centerHz: number): QueryClient {
  const client = testQueryClient();
  client.setQueryData(RESOLVED_KEY, {
    patch: { nodes: [{ id: "radio1", runs: { runs: "radio", device_set: 1 } }] },
  });
  client.setQueryData(STATE_KEY, state({ center_hz: centerHz }));
  return client;
}

function patcher(client: QueryClient) {
  return renderHook(useDevicePatch, undefined, (ui) => withQueries(ui, client));
}

async function sent(request: Request | undefined): Promise<DeviceSettings> {
  return (await request?.json()) as DeviceSettings;
}

describe("useDevicePatch", () => {
  it("shows a change at once and sends it", async () => {
    const server = fakeServer({ [PATCH]: DONE });
    const hook = await patcher(radioAt(100e6));
    await update(() => hook.current.applyPatch("radio1", { center_hz: 101e6 }));
    expect(hook.current.cachedSettings("radio1")?.center_hz).toBe(101e6);
    await waitFor(() => expect(server.calls(PATCH)).toBe(1));
    expect(await sent(server.requests(PATCH)[0])).toEqual({ center_hz: 101e6 });
  });

  it("holds a burst behind the change on its way and sends only what it ends on", async () => {
    const first = deferred<Response>();
    const server = fakeServer({
      [PATCH]: () => (server.calls(PATCH) === 1 ? first.promise : DONE()),
    });
    const hook = await patcher(radioAt(100e6));
    await update(() => {
      for (const hz of [101e6, 102e6, 103e6]) {
        hook.current.applyPatch("radio1", { center_hz: hz });
      }
      hook.current.applyPatch("radio1", { ppm: 5 });
    });
    await waitFor(() => expect(server.calls(PATCH)).toBe(1));
    await update(() => first.resolve(DONE()));
    await waitFor(() => expect(server.calls(PATCH)).toBe(2));
    const [before, after] = server.requests(PATCH);
    expect(await sent(before)).toEqual({ center_hz: 101e6 });
    expect(await sent(after)).toEqual({ center_hz: 103e6, ppm: 5 });
  });

  it("shows a held change again over state read while it waited", async () => {
    const first = deferred<Response>();
    const server = fakeServer({
      [PATCH]: () => (server.calls(PATCH) === 1 ? first.promise : DONE()),
    });
    const client = radioAt(100e6);
    const hook = await patcher(client);
    await update(() => {
      hook.current.applyPatch("radio1", { center_hz: 101e6 });
      hook.current.applyPatch("radio1", { center_hz: 102e6 });
    });
    await waitFor(() => expect(server.calls(PATCH)).toBe(1));
    client.setQueryData(STATE_KEY, state({ center_hz: 101e6 }));
    await update(() => first.resolve(DONE()));
    await waitFor(() => expect(server.calls(PATCH)).toBe(2));
    expect(hook.current.cachedSettings("radio1")?.center_hz).toBe(102e6);
  });

  it("reads state again only once nothing is left to send", async () => {
    const first = deferred<Response>();
    const server = fakeServer({
      [PATCH]: () => (server.calls(PATCH) === 1 ? first.promise : DONE()),
    });
    const client = radioAt(100e6);
    const hook = await patcher(client);
    await update(() => {
      hook.current.applyPatch("radio1", { center_hz: 101e6 });
      hook.current.applyPatch("radio1", { center_hz: 102e6 });
    });
    await waitFor(() => expect(server.calls(PATCH)).toBe(1));
    expect(client.getQueryState(STATE_KEY)?.isInvalidated).toBe(false);
    await update(() => first.resolve(DONE()));
    await waitFor(() => expect(client.getQueryState(STATE_KEY)?.isInvalidated).toBe(true));
    expect(server.calls(PATCH)).toBe(2);
  });

  it("moves the centre with a converter offset", async () => {
    const server = fakeServer({ [PATCH]: DONE });
    const hook = await patcher(radioAt(100e6));
    await update(() => hook.current.applyPatch("radio1", { offset_hz: 1e6 }));
    await waitFor(() => expect(server.calls(PATCH)).toBe(1));
    expect(await sent(server.requests(PATCH)[0])).toEqual({ offset_hz: 1e6, center_hz: 101e6 });
  });

  it("sends nothing for a node that runs no radio", async () => {
    const server = fakeServer({ [PATCH]: DONE });
    const hook = await patcher(radioAt(100e6));
    await update(() => hook.current.applyPatch("scope1", { center_hz: 101e6 }));
    await update(() => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(server.calls(PATCH)).toBe(0);
    expect(hook.current.cachedSettings("scope1")).toBeUndefined();
  });
});

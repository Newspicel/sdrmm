import { QueryClient } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  CHANNEL_TYPES_KEY,
  DECODER_LOG_KEY,
  decoderLogGroupsQuery,
  PATCH_CATALOG_KEY,
  PHONES_KEY,
  STATE_KEY,
  TOOL_RUN_KEY,
  WORKSPACES_KEY,
} from "./api";
import { invalidateReads, invalidateScope, LOG_GROUPS_REST_MS } from "./useSdrSocket";

function seeded(): QueryClient {
  const client = new QueryClient();
  client.setQueryData(PHONES_KEY, { phones: [] });
  client.setQueryData(STATE_KEY, { device_sets: [] });
  return client;
}

describe("invalidateScope", () => {
  it("refreshes the phone list when phones change", () => {
    const client = seeded();
    invalidateScope(client, { scope: "phones" });
    expect(client.getQueryState(PHONES_KEY)?.isInvalidated).toBe(true);
    expect(client.getQueryState(STATE_KEY)?.isInvalidated).toBe(false);
  });

  it("leaves every query alone when missions change", () => {
    const client = seeded();
    invalidateScope(client, { scope: "missions" });
    expect(client.getQueryState(PHONES_KEY)?.isInvalidated).toBe(false);
    expect(client.getQueryState(STATE_KEY)?.isInvalidated).toBe(false);
  });

  it("refreshes channel types and the catalog when plugins reload", () => {
    const client = seeded();
    client.setQueryData(CHANNEL_TYPES_KEY, { channels: [] });
    client.setQueryData(PATCH_CATALOG_KEY, {});
    invalidateScope(client, { scope: "decoders" });
    expect(client.getQueryState(CHANNEL_TYPES_KEY)?.isInvalidated).toBe(true);
    expect(client.getQueryState(PATCH_CATALOG_KEY)?.isInvalidated).toBe(true);
    expect(client.getQueryState(STATE_KEY)?.isInvalidated).toBe(false);
  });

  it("reads stored settings again when plugins reload, as the new build shapes them", () => {
    const client = seeded();
    client.setQueryData([...WORKSPACES_KEY, 1], {});
    invalidateScope(client, { scope: "decoders" });
    expect(client.getQueryState([...WORKSPACES_KEY, 1])?.isInvalidated).toBe(true);
  });

  it("refreshes only the one workspace a dial step touched", () => {
    const client = seeded();
    client.setQueryData(WORKSPACES_KEY, { workspaces: [] });
    client.setQueryData([...WORKSPACES_KEY, 1], {});
    client.setQueryData([...WORKSPACES_KEY, 2], {});
    invalidateScope(client, { scope: "workspace", id: 1 });
    expect(client.getQueryState([...WORKSPACES_KEY, 1])?.isInvalidated).toBe(true);
    expect(client.getQueryState([...WORKSPACES_KEY, 2])?.isInvalidated).toBe(false);
    expect(client.getQueryState(WORKSPACES_KEY)?.isInvalidated).toBe(false);
  });
});

describe("a growing decoder log", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("rereads the rows at every hint and the groups after a rest", async () => {
    vi.useFakeTimers();
    const client = new QueryClient();
    const rows = [...DECODER_LOG_KEY, {}];
    const groups = decoderLogGroupsQuery({}, "frequency").queryKey;
    const fill = () => {
      client.setQueryData(rows, {});
      client.setQueryData(groups, { dropped: 0, groups: [], total: 0 });
    };
    const stale = () => [rows, groups].map((key) => client.getQueryState(key)?.isInvalidated);

    fill();
    invalidateScope(client, { scope: "decoder_log" });
    expect(stale()).toEqual([true, true]);

    await vi.advanceTimersByTimeAsync(10);
    fill();
    invalidateScope(client, { scope: "decoder_log" });
    expect(stale()).toEqual([true, false]);

    await vi.advanceTimersByTimeAsync(LOG_GROUPS_REST_MS);
    expect(stale()).toEqual([true, true]);
  });
});

describe("invalidateReads", () => {
  it("refreshes what the server serves without re-running a tool", () => {
    const client = seeded();
    client.setQueryData([...TOOL_RUN_KEY, { tool: "nanovna" }], { ok: true });

    invalidateReads(client);

    expect(client.getQueryState(STATE_KEY)?.isInvalidated).toBe(true);
    expect(client.getQueryState(PHONES_KEY)?.isInvalidated).toBe(true);
    expect(client.getQueryState([...TOOL_RUN_KEY, { tool: "nanovna" }])?.isInvalidated).toBe(false);
  });

  it("greets without reopening a tool's serial port on every reconnect", () => {
    const client = seeded();
    client.setQueryData([...TOOL_RUN_KEY, { tool: "nanovna" }], { ok: true });

    invalidateScope(client, { scope: "all" });

    expect(client.getQueryState(STATE_KEY)?.isInvalidated).toBe(true);
    expect(client.getQueryState([...TOOL_RUN_KEY, { tool: "nanovna" }])?.isInvalidated).toBe(false);
  });
});

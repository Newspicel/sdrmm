import { describe, expect, it } from "vitest";
import {
  CATALOG_PATH,
  CHANNEL_TYPES_PATH,
  type DemoSession,
  ENCODER_TYPES_PATH,
  type RecordedResponse,
} from "../../../web/e2e/demoSession";
import CATALOG from "../../../web/src/generated/catalog-fixture.json";
import CHANNEL_TYPES from "../../../web/src/generated/channel-types.json";
import ENCODER_TYPES from "../../../web/src/generated/encoder-types.json";
import { DemoServer } from "./server";

function recorded(path: string, body: unknown): RecordedResponse {
  return {
    method: "GET",
    path,
    status: 200,
    contentType: "application/json",
    body: JSON.stringify(body),
  };
}

const SNAPSHOT = { version: 4, graph: { nodes: [], edges: [] } };
const DETAIL = {
  id: 2,
  name: "Demo",
  nodes: 0,
  revision: 5,
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
  snapshot: SNAPSHOT,
};
const RADIO = "radio";
const CHANNEL = "voice";
const STATE = {
  device_sets: [
    {
      id: 0,
      settings: { center_hz: 100 },
      channels: [{ id: 1, node: CHANNEL, settings: { frequency_hz: 5 } }],
    },
  ],
};
const RESOLVED = {
  patch: { nodes: [{ id: RADIO, runs: { runs: "radio", device_set: 0 } }] },
  problems: [],
};

function server(): DemoServer {
  const session: DemoSession = {
    scene: "test",
    title: "test",
    speaker: null,
    loopMs: 1000,
    greeting: [],
    streams: [],
    events: [],
    responses: [
      recorded("/api/state", STATE),
      recorded("/api/workspaces/active/resolved", RESOLVED),
      recorded("/api/workspaces", { workspaces: [{ ...DETAIL, snapshot: undefined }] }),
      recorded("/api/workspaces/2", DETAIL),
      recorded("/api/decoderlog?limit=500", { records: ["a"] }),
    ],
  };
  return new DemoServer(session);
}

async function call(target: DemoServer, method: string, path: string, body?: unknown) {
  const response = target.handle(
    method,
    new URL(path, "http://demo"),
    body === undefined ? null : JSON.stringify(body),
  );
  return { status: response.status, body: response.status === 204 ? null : await response.json() };
}

describe("DemoServer", () => {
  it("replays a recorded GET with its query", async () => {
    expect((await call(server(), "GET", "/api/decoderlog?limit=500")).body).toEqual({
      records: ["a"],
    });
  });

  it("serves the generated node catalog", async () => {
    expect((await call(server(), "GET", CATALOG_PATH)).body).toEqual(CATALOG);
  });

  it("answers a channel band from its generated type", async () => {
    const nfm = CHANNEL_TYPES.types.find((type) => type.type_id === "nfm");
    const params = { type: "nfm", settings: {} };
    expect((await call(server(), "POST", "/api/channeltypes/band", params)).body).toEqual(
      nfm?.band,
    );
    expect((await call(server(), "POST", "/api/channeltypes/band", { type: "nope" })).status).toBe(
      400,
    );
  });

  it("serves the generated channel and encoder types", async () => {
    expect((await call(server(), "GET", CHANNEL_TYPES_PATH)).body).toEqual(CHANNEL_TYPES);
    expect((await call(server(), "GET", ENCODER_TYPES_PATH)).body).toEqual(ENCODER_TYPES);
  });

  it("answers an unrecorded GET with an API error", async () => {
    const answer = await call(server(), "GET", "/api/images");
    expect(answer.status).toBe(404);
    expect(typeof answer.body.error).toBe("string");
  });

  it("keeps a saved workspace and bumps its revision", async () => {
    const target = server();
    const moved = { ...SNAPSHOT, settings: { band_ruler: true } };
    const info = await call(target, "PUT", "/api/workspaces/2", { revision: 5, snapshot: moved });
    expect(info.body.revision).toBe(6);
    const detail = await call(target, "GET", "/api/workspaces/2");
    expect(detail.body.snapshot).toEqual(moved);
    expect(detail.body.history.can_undo).toBe(true);
    const list = await call(target, "GET", "/api/workspaces");
    expect(list.body.workspaces[0].revision).toBe(6);
  });

  it("undoes and redoes a save", async () => {
    const target = server();
    const moved = { ...SNAPSHOT, settings: { band_ruler: true } };
    await call(target, "PUT", "/api/workspaces/2", { revision: 5, snapshot: moved });
    expect((await call(target, "POST", "/api/workspaces/2/undo")).body.snapshot).toEqual(SNAPSHOT);
    expect((await call(target, "POST", "/api/workspaces/2/redo")).body.snapshot).toEqual(moved);
  });

  it("merges a retune into the state", async () => {
    const target = server();
    await call(target, "PATCH", `/api/workspaces/active/nodes/${RADIO}/device`, {
      center_hz: 200,
    });
    await call(target, "PATCH", `/api/workspaces/active/nodes/${CHANNEL}/channel`, {
      settings: { frequency_hz: 9 },
    });
    const state = await call(target, "GET", "/api/state");
    expect(state.body.device_sets[0].settings.center_hz).toBe(200);
    expect(state.body.device_sets[0].channels[0].settings.frequency_hz).toBe(9);
  });

  it("tunes a node by action", async () => {
    const target = server();
    const tuned = await call(target, "POST", `/api/workspaces/active/nodes/${CHANNEL}/actions`, {
      action: "tune",
      with: { freq_hz: 7 },
    });
    expect(tuned.body).toEqual({ result: "tuned" });
    const state = await call(target, "GET", "/api/state");
    expect(state.body.device_sets[0].channels[0].settings.frequency_hz).toBe(7);
  });

  it("accepts other writes without a body", async () => {
    expect((await call(server(), "POST", "/api/bookmarks", {})).status).toBe(204);
  });
});

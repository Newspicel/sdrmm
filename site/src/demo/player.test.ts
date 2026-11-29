import { describe, expect, it } from "vitest";
import type { DemoSession } from "../../../web/e2e/demoSession";
import { Player } from "./player";

const SPECTRUM = {
  type: "SubscribePort",
  data: { node: "scope", port: "iq", params: { fps: 30, bins: 1024 } },
};
const STARTED = JSON.stringify({
  type: "PortStream",
  data: { stream_id: 4, node: "scope", port: "iq", source: "dev", kind: "spectrum" },
});

function session(): DemoSession {
  const bytes = new Uint8Array(16);
  bytes[0] = 1;
  return {
    scene: "test",
    title: "test",
    speaker: null,
    loopMs: 1000,
    responses: [],
    greeting: ['{"type":"Hello"}'],
    streams: [
      {
        key: 'Port:[["node","scope"],["port","iq"]]',
        started: STARTED,
        frames: [{ at: 100, binary: btoa(String.fromCharCode(...bytes)) }],
      },
    ],
    events: [{ at: 500, text: '{"type":"ChannelLevels"}' }],
  };
}

function harness() {
  let clock = 0;
  const sent: (string | ArrayBuffer)[] = [];
  const player = new Player(
    session(),
    (data) => sent.push(data),
    () => clock,
  );
  return {
    player,
    sent,
    advance(ms: number) {
      clock += ms;
      player.tick();
    },
  };
}

const AUDIO = {
  type: "SubscribePort",
  data: { node: "speaker", port: "audio", params: { spectrum: true } },
};

function speakerSession(): DemoSession {
  const frame = btoa(String.fromCharCode(...new Uint8Array(16)));
  const stream = (kind: string, id: number) => ({
    key: 'Port:[["node","speaker"],["port","audio"]]',
    started: JSON.stringify({ type: "PortStream", data: { stream_id: id, kind } }),
    frames: [{ at: 100, binary: frame }],
  });
  return { ...session(), streams: [stream("audio", 1), stream("spectrum", 2)] };
}

describe("Player", () => {
  it("replays every stream one subscription opened", () => {
    const sent: (string | ArrayBuffer)[] = [];
    let clock = 0;
    const player = new Player(
      speakerSession(),
      (data) => sent.push(data),
      () => clock,
    );
    player.open();
    player.command(JSON.stringify(AUDIO));
    clock = 200;
    player.tick();
    const kinds = sent
      .filter((data): data is string => typeof data === "string" && data.includes("PortStream"))
      .map((data) => (JSON.parse(data) as { data: { kind: string } }).data.kind);
    expect(kinds).toEqual(["audio", "spectrum"]);
    expect(sent.filter((data) => data instanceof ArrayBuffer)).toHaveLength(2);
  });

  it("greets on open", () => {
    const { player, sent } = harness();
    player.open();
    expect(sent).toEqual(['{"type":"Hello"}']);
  });

  it("answers a recorded subscription with its stream", () => {
    const { player, sent, advance } = harness();
    player.open();
    player.command(JSON.stringify(SPECTRUM));
    advance(200);
    expect(sent[1]).toBe(STARTED);
    expect(sent[2]).toBeInstanceOf(ArrayBuffer);
  });

  it("sends no frames without a subscription", () => {
    const { player, sent, advance } = harness();
    player.open();
    advance(200);
    expect(sent.some((data) => data instanceof ArrayBuffer)).toBe(false);
  });

  it("stops frames after an unsubscribe", () => {
    const { player, sent, advance } = harness();
    player.open();
    player.command(JSON.stringify(SPECTRUM));
    player.command(
      JSON.stringify({ type: "UnsubscribePort", data: { node: "scope", port: "iq" } }),
    );
    advance(200);
    expect(sent.some((data) => data instanceof ArrayBuffer)).toBe(false);
  });

  it("loops recorded events", () => {
    const { player, sent, advance } = harness();
    player.open();
    advance(2600);
    expect(sent.filter((data) => data === '{"type":"ChannelLevels"}')).toHaveLength(3);
  });
});

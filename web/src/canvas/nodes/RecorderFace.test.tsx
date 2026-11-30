import { describe, expect, it } from "vitest";
import type {
  ChannelInfo,
  DeviceInfo,
  DeviceSet,
  PatchGraph,
  RecordingStatus,
} from "../../lib/types";
import { renderFace } from "../../test/faceHarness";
import { deviceSet, placed } from "../../test/fixtures";
import { resolvedNodeOf, resolvedPatch, resolvedPort } from "../../test/resolved";
import { RecorderFace } from "./RecorderFaces";

const RADIO: DeviceInfo = {
  driver: "ad936x",
  key: "192.168.1.10:30431",
  label: "AntSDR AD9361",
};

const TAKE: RecordingStatus = {
  bytes: 167_317_504,
  file: "rec_0_20261009T114426Z",
  overruns: 0,
  samples: 20_914_688,
  started_at: "2026-10-09T11:44:26Z",
  node: "rec",
};

function recorder(recording: boolean, pre_roll_s = 0) {
  return placed("rec", { kind: "recorder", data: { recording, pre_roll_s } });
}

function render(wired: boolean, recording: RecordingStatus | null, inspected = false): string {
  const node = recorder(recording !== null);
  const device = placed("dev", {
    kind: "device",
    data: { device: { backend: RADIO.driver, key: RADIO.key } },
  });
  const graph: PatchGraph = {
    nodes: [device, node],
    edges: wired ? [{ from: { node: "dev", port: "iq" }, to: { node: "rec", port: "iq" } }] : [],
  };
  const devices = new Map<string, DeviceSet>([
    ["dev", deviceSet({ device: RADIO, settings: { sample_rate: 8e6 }, recording })],
  ]);
  return renderFace(RecorderFace, node, { graph, devices, inspected });
}

const NFM: ChannelInfo = {
  id: 2,
  node: "nfm",
  stream: 0,
  settings: { frequency_hz: 446_006_250, params: { type: "nfm", settings: {} } },
};

function renderChannels(baseband: RecordingStatus | null): string {
  const node = recorder(baseband !== null);
  const resolved = resolvedPatch([
    resolvedNodeOf("rec", "recorder", [
      resolvedPort(
        { name: "baseband", port_type: "baseband", direction: "in", multi: "many" },
        {
          feeds: [
            {
              source: "nfm",
              port: "baseband",
              tap: { tap: "channels", channels: [{ device_set: 1, channel: 2 }] },
            },
          ],
        },
      ),
    ]),
  ]);
  const channel = { ...NFM, baseband_recording: baseband };
  return renderFace(RecorderFace, node, {
    graph: { nodes: [node], edges: [] },
    devices: new Map([["radio", deviceSet({ id: 1, channels: [channel] })]]),
    resolved,
    inspected: true,
  });
}

function rows(html: string): string[] {
  return ["File", "Time", "Written"].filter((label) => html.includes(`>${label}<`));
}

describe("RecorderFace", () => {
  it("keeps time and size in place before a take exists", () => {
    expect(rows(render(false, null))).toEqual(["File", "Time", "Written"]);
    expect(rows(render(true, null))).toEqual(["File", "Time", "Written"]);
    expect(rows(render(true, TAKE))).toEqual(["File", "Time", "Written"]);
  });

  it("offers Record only once a device's IQ is wired in", () => {
    expect(render(false, null)).toMatch(
      /<button(?=[^>]*disabled="")[^>]*title="Wire a device&#x27;s IQ in"/,
    );
    expect(render(true, null)).not.toContain('disabled=""');
  });

  it("reads out the file and size while recording", () => {
    const html = render(true, TAKE);
    expect(html).toContain(">rec_0_20261009T114426Z<");
    expect(html).toContain(">167.3 MB<");
    expect(html).toContain(">Stop<");
  });

  it("sets pre-roll in the inspector, not on the face", () => {
    expect(render(true, null)).not.toContain("Pre-roll");
    expect(render(true, null, true)).toContain("Pre-roll");
  });

  it("shows only the take its own node started", () => {
    const html = render(true, { ...TAKE, node: "other" });
    expect(html).not.toContain("rec_0_20261009T114426Z");
  });

  it("records each wired channel's baseband to its own file", () => {
    const idle = renderChannels(null);
    expect(idle).toContain(">NFM<");
    expect(idle).not.toContain("Pre-roll");
    const html = renderChannels({ ...TAKE, file: "bb_1_2" });
    expect(html).toContain(">bb_1_2<");
    expect(html).toContain(">Stop<");
  });
});

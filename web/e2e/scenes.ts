import { expect, type Locator, type Page } from "@playwright/test";
import { paramsWith } from "../src/components/channelSettings";
import { WORKSPACE_SNAPSHOT_VERSION } from "../src/lib/limits";
import type {
  ChannelInfo,
  ChannelSettings,
  DeviceInfo,
  DeviceRef,
  DeviceSet,
  PatchNode,
  RackSlot,
  StateSnapshot,
  WorkspaceSnapshot,
} from "../src/lib/types";
import {
  type Box,
  face,
  fitPatch,
  laneWires,
  node,
  nodeUrl,
  numbers,
  radioNodeOf,
  readout,
  stage,
  wire,
} from "./canvas";

const BAND: DeviceRef = { backend: "virtual", key: "band" };
const KRAKEN: DeviceRef = { backend: "virtual", key: "kraken5" };
const BAND_CENTER_HZ = 100_000_000;
const ATV_RECORDING_RATE_HZ = 2_400_000;
const ISS_TLE = [
  "ISS (ZARYA)",
  "1 25544U 98067A   24001.50000000  .00016717  00000-0  30306-3 0  9999",
  "2 25544  51.6416 247.4627 0006703 130.5360 325.0288 15.50377579432041",
].join("\n");
const SSTV_PICTURE = /Robot 36/;
const SCAN_RESTARTED = 0.1;
const SCAN_SHOWN = 0.85;

export interface Scene {
  id: string;
  title: string;
  stage(page: Page): Promise<void>;
  shows(page: Page): Locator[];
  ready(page: Page): Promise<void>;
  settle?(page: Page): Promise<void>;
  speaker?: string;
  settleSeconds: number;
}

function channel(id: string, type: string, box: Box): PatchNode {
  return node(id, { kind: "channel", data: { channel_type: type } }, box);
}

function slot(id: string, cell: Box): RackSlot {
  return { node: id, x: cell.x, y: cell.y, w: cell.w, h: cell.h };
}

async function recording(page: Page, stem: string): Promise<DeviceRef> {
  const body: { devices: DeviceInfo[] } = await page.request
    .get("/api/devices")
    .then((response) => response.json());
  const found = body.devices.find((device) => device.label.startsWith(stem));
  if (found === undefined) {
    throw new Error(`a recording device for ${stem}`);
  }
  return { backend: found.driver, key: found.key };
}

async function deviceSet(page: Page, device: DeviceRef): Promise<DeviceSet> {
  const state: StateSnapshot = await page.request.get("/api/state").then((r) => r.json());
  const set = state.device_sets.find((candidate) => candidate.device.key === device.key);
  if (set === undefined) {
    throw new Error(`an open device set for ${device.key}`);
  }
  return set;
}

async function amend(
  page: Page,
  device: DeviceRef,
  type: string,
  change: (open: ChannelInfo) => Partial<ChannelSettings>,
): Promise<void> {
  const set = await deviceSet(page, device);
  for (const open of set.channels) {
    if (open.settings.params.type !== type) {
      continue;
    }
    const response = await page.request.patch(nodeUrl(open.node ?? "", "channel"), {
      data: { settings: { ...open.settings, ...change(open) } },
    });
    if (!response.ok()) {
      throw new Error(`setting channel ${open.id}: ${await response.text()}`);
    }
  }
}

async function tune(page: Page, device: DeviceRef, offsets: Record<string, number>): Promise<void> {
  const set = await deviceSet(page, device);
  const centerHz = device === BAND ? BAND_CENTER_HZ : (set.settings.center_hz ?? 0);
  for (const [type, offset] of Object.entries(offsets)) {
    await amend(page, device, type, () => ({ frequency_hz: centerHz + offset }));
  }
  if (set.settings.center_hz === centerHz) {
    return;
  }
  const response = await page.request.patch(
    nodeUrl(await radioNodeOf(page.request, set.id), "device"),
    {
      data: { ...set.settings, center_hz: centerHz },
    },
  );
  if (!response.ok()) {
    throw new Error(`centering ${device.key}: ${await response.text()}`);
  }
}

function drawnDown(shell: Locator): Promise<number> {
  return shell.locator("canvas").evaluate((element) => {
    const painted = element as HTMLCanvasElement;
    const context = painted.getContext("2d");
    if (context === null) {
      return 0;
    }
    const { data, width, height } = context.getImageData(0, 0, painted.width, painted.height);
    for (let row = height - 1; row >= 0; row--) {
      for (let column = 0; column < width; column++) {
        const at = (row * width + column) * 4;
        if (data[at] !== 0 || data[at + 1] !== 0 || data[at + 2] !== 0) {
          return (row + 1) / height;
        }
      }
    }
    return 0;
  });
}

async function midScan(shell: Locator): Promise<void> {
  await expect
    .poll(() => drawnDown(shell), { timeout: 60_000, intervals: [200] })
    .toBeLessThan(SCAN_RESTARTED);
  await expect
    .poll(() => drawnDown(shell), { timeout: 60_000, intervals: [100] })
    .toBeGreaterThanOrEqual(SCAN_SHOWN);
}

async function fitForCapture(page: Page): Promise<void> {
  await fitPatch(page);
  await letGo(page);
}

/** Closes the inspector and drops the selection, so a capture shows the whole patch. */
async function letGo(page: Page): Promise<void> {
  await page.keyboard.press("Escape");
  const box = await page.locator(".react-flow__pane").boundingBox();
  if (box === null) {
    throw new Error("a pane to click");
  }
  await page.mouse.click(box.x + 12, box.y + 12);
  await idle(page);
}

async function idle(page: Page): Promise<void> {
  await page.mouse.move(0, 0);
  await page
    .locator("body")
    .evaluate((element) => (element.ownerDocument.activeElement as HTMLElement | null)?.blur());
}

function rackSlot(page: Page, id: string): Locator {
  return page.locator(`.grid > [data-id="${id}"]`);
}

function sstvPicture(shell: Locator): Locator {
  return shell.getByRole("img", { name: SSTV_PICTURE }).first();
}

async function showRack(page: Page): Promise<void> {
  await page.getByRole("group", { name: "View" }).getByRole("button", { name: "Rack" }).click();
}

export async function listen(page: Page, id: string): Promise<void> {
  const shell = face(page, id);
  await shell.click();
  await shell.getByRole("button", { name: /^play$/i }).click();
  await letGo(page);
}

function bandPatch(): WorkspaceSnapshot {
  return {
    version: WORKSPACE_SNAPSHOT_VERSION,
    graph: {
      nodes: [
        node("dev", { kind: "device", data: { device: BAND } }, { x: 0, y: 0, w: 420, h: 236 }),
        channel("ch", "nfm", { x: 540, y: 0, w: 460, h: 331 }),
        node("scope", { kind: "scope" }, { x: 540, y: 371, w: 880, h: 400 }),
        node("speaker", { kind: "speaker", data: {} }, { x: 1140, y: 0, w: 280, h: 204 }),
      ],
      edges: [
        wire(["dev", "iq"], ["scope", "iq"]),
        wire(["dev", "iq"], ["ch", "iq"]),
        wire(["ch", "audio"], ["speaker", "audio"]),
      ],
    },
  };
}

const patch: Scene = {
  id: "patch",
  title: "one radio feeding several channels",
  speaker: "speaker",
  settleSeconds: 10,
  shows: (page) => [face(page, "scope").locator("canvas").first()],
  async stage(page) {
    await stage(page, "Test band", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device: BAND } }, { x: 0, y: 0, w: 420, h: 236 }),
          node("scope", { kind: "scope" }, { x: 1140, y: 0, w: 760, h: 400 }),
          channel("nfm", "nfm", { x: 540, y: 100, w: 460, h: 331 }),
          channel("am", "am", { x: 540, y: 471, w: 460, h: 229 }),
          channel("wfm", "wfm", { x: 540, y: 740, w: 460, h: 255 }),
          node("speaker", { kind: "speaker", data: {} }, { x: 1140, y: 440, w: 280, h: 204 }),
          node("udp", { kind: "network_export", data: {} }, { x: 1140, y: 684, w: 280, h: 242 }),
          node(
            "rec",
            { kind: "audio_recorder", data: { recording: false } },
            { x: 1140, y: 966, w: 280, h: 104 },
          ),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["nfm", "iq"]),
          wire(["dev", "iq"], ["am", "iq"]),
          wire(["dev", "iq"], ["wfm", "iq"]),
          wire(["nfm", "audio"], ["speaker", "audio"]),
          wire(["wfm", "audio"], ["rec", "audio"]),
          wire(["am", "baseband"], ["udp", "baseband"]),
        ],
      },
    });
    await tune(page, BAND, { nfm: 300_000, am: -300_000, wfm: 600_000 });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect(face(page, "scope").getByText(/MHz/).first()).toBeVisible();
  },
};

const spectrum: Scene = {
  id: "spectrum",
  title: "the spectrum and waterfall",
  settleSeconds: 26,
  shows: (page) => [rackSlot(page, "scope").locator("canvas").first()],
  async stage(page) {
    const snapshot = bandPatch();
    snapshot.rack = { slots: [slot("scope", { x: 0, y: 0, w: 12, h: 8 })] };
    await stage(page, "Spectrum", snapshot);
    await tune(page, BAND, { nfm: 300_000 });
    await showRack(page);
    const scope = rackSlot(page, "scope");
    await expect(scope).toBeVisible();
    await scope.getByRole("button", { name: "Inspect" }).click();
    const inspector = page.getByRole("complementary", { name: "Inspector" });
    await inspector.getByRole("button", { name: /^viridis$/i }).click();
    await inspector.getByRole("button", { name: "Close inspector" }).click();
    await idle(page);
  },
  async ready(page) {
    await expect(rackSlot(page, "scope").getByText(/MHz/).first()).toBeVisible();
  },
};

const adsb: Scene = {
  id: "adsb",
  title: "aircraft on the map",
  settleSeconds: 20,
  shows: (page) => [face(page, "map").locator("canvas").first(), face(page, "log")],
  async stage(page) {
    const device = await recording(page, "adsb_squitters_2m");
    await stage(page, "Aircraft (ADS-B)", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device } }, { x: 0, y: 0, w: 420, h: 160 }),
          channel("ch", "adsb", { x: 540, y: 0, w: 420, h: 141 }),
          node("scope", { kind: "scope" }, { x: 0, y: 181, w: 960, h: 819 }),
          node("map", { kind: "map" }, { x: 1100, y: 0, w: 800, h: 560 }),
          node("log", { kind: "decoder_log", data: {} }, { x: 1100, y: 600, w: 800, h: 400 }),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["ch", "iq"]),
          wire(["ch", "events"], ["map", "events"]),
          wire(["ch", "events"], ["log", "events"]),
        ],
      },
    });
    await tune(page, device, { adsb: 0 });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect(face(page, "map").getByText("Aircraft")).toBeVisible();
    await expect(
      face(page, "log")
        .getByText(/DLH123/)
        .first(),
    ).toBeVisible({ timeout: 60_000 });
    await face(page, "map").getByRole("button", { name: "Zoom out" }).click();
    await idle(page);
  },
};

const ais: Scene = {
  id: "ais",
  title: "ships on the map",
  settleSeconds: 16,
  shows: (page) => [face(page, "map").locator("canvas").first(), face(page, "log")],
  async stage(page) {
    const device = await recording(page, "ais_position_240k");
    await stage(page, "Ships (AIS)", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device } }, { x: 0, y: 0, w: 420, h: 160 }),
          channel("ch", "ais", { x: 540, y: 0, w: 420, h: 153 }),
          node("scope", { kind: "scope" }, { x: 0, y: 193, w: 960, h: 807 }),
          node("map", { kind: "map" }, { x: 1100, y: 0, w: 800, h: 760 }),
          node("log", { kind: "decoder_log", data: {} }, { x: 1100, y: 800, w: 800, h: 200 }),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["ch", "iq"]),
          wire(["ch", "events"], ["map", "events"]),
          wire(["ch", "events"], ["log", "events"]),
        ],
      },
    });
    await tune(page, device, { ais: 25_000 });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect(
      face(page, "log")
        .getByText(/211234560/)
        .first(),
    ).toBeVisible({ timeout: 60_000 });
  },
};

const sstv: Scene = {
  id: "sstv",
  title: "an SSTV picture as it lands",
  settleSeconds: 0,
  shows: (page) => [sstvPicture(face(page, "video")), face(page, "video").locator("canvas")],
  async stage(page) {
    const device = await recording(page, "sstv_robot36_48k");
    await stage(page, "SSTV", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device } }, { x: 0, y: 0, w: 420, h: 160 }),
          channel("ch", "sstv", { x: 540, y: 0, w: 420, h: 218 }),
          node("scope", { kind: "scope" }, { x: 0, y: 258, w: 960, h: 622 }),
          node("video", { kind: "video" }, { x: 1100, y: 0, w: 800, h: 880 }),
          node("log", { kind: "decoder_log", data: {} }, { x: 0, y: 920, w: 1900, h: 200 }),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["ch", "iq"]),
          wire(["ch", "video"], ["video", "video"]),
          wire(["ch", "events"], ["log", "events"]),
        ],
      },
    });
    await tune(page, device, { sstv: 4_000 });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect(sstvPicture(face(page, "video"))).toBeVisible({ timeout: 120_000 });
  },
  async settle(page) {
    await midScan(face(page, "video"));
  },
};

const pocsag: Scene = {
  id: "pocsag",
  title: "decoded pager traffic",
  settleSeconds: 10,
  shows: (page) => [face(page, "log")],
  async stage(page) {
    const device = await recording(page, "pocsag_1200_240k");
    await stage(page, "Pagers (POCSAG)", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device } }, { x: 0, y: 0, w: 420, h: 160 }),
          channel("ch", "pocsag", { x: 540, y: 0, w: 420, h: 217 }),
          node(
            "hook",
            {
              kind: "event_output",
              data: {
                target: {
                  service: "webhook",
                  url: "https://dispatch.example.org/pocsag",
                  format: "json",
                },
              },
            },
            { x: 1100, y: 803, w: 280, h: 197 },
          ),
          node("scope", { kind: "scope" }, { x: 0, y: 257, w: 960, h: 743 }),
          node("log", { kind: "decoder_log", data: {} }, { x: 1100, y: 0, w: 800, h: 763 }),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["ch", "iq"]),
          wire(["ch", "events"], ["log", "events"]),
          wire(["ch", "events"], ["hook", "events"]),
        ],
      },
    });
    await tune(page, device, { pocsag: 50_000 });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect(
      face(page, "log")
        .getByText(/SDRmm FIXTURE/)
        .first(),
    ).toBeVisible({ timeout: 60_000 });
  },
};

const ft8: Scene = {
  id: "ft8",
  title: "a busy FT8 slot",
  settleSeconds: 10,
  shows: (page) => [face(page, "log")],
  async stage(page) {
    const device = await recording(page, "ft8_20m_busy_12k");
    await stage(page, "Weak signal (FT8)", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device } }, { x: 0, y: 0, w: 420, h: 160 }),
          channel("ch", "ft8", { x: 540, y: 0, w: 420, h: 229 }),
          node("scope", { kind: "scope" }, { x: 0, y: 269, w: 960, h: 731 }),
          node("log", { kind: "decoder_log", data: {} }, { x: 1100, y: 0, w: 800, h: 1000 }),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["ch", "iq"]),
          wire(["ch", "events"], ["log", "events"]),
        ],
      },
    });
    await tune(page, device, { ft8: 0 });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect(face(page, "log").getByText(/OH8JK/).first()).toBeVisible({ timeout: 180_000 });
  },
};

const rds: Scene = {
  id: "rds",
  title: "broadcast FM with RDS",
  speaker: "speaker",
  settleSeconds: 16,
  shows: (page) => [face(page, "readout"), face(page, "log")],
  async stage(page) {
    const device = await recording(page, "rds_station_960k");
    await stage(page, "Broadcast FM (RDS)", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device } }, { x: 0, y: 0, w: 420, h: 160 }),
          channel("ch", "wfm", { x: 540, y: 0, w: 460, h: 255 }),
          node("scope", { kind: "scope" }, { x: 0, y: 295, w: 1000, h: 705 }),
          node("speaker", { kind: "speaker", data: {} }, { x: 1140, y: 0, w: 280, h: 204 }),
          node("readout", { kind: "readout" }, { x: 1140, y: 244, w: 760, h: 220 }),
          node("log", { kind: "decoder_log", data: {} }, { x: 1140, y: 504, w: 760, h: 496 }),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["ch", "iq"]),
          wire(["ch", "audio"], ["speaker", "audio"]),
          wire(["ch", "events"], ["readout", "events"]),
          wire(["ch", "events"], ["log", "events"]),
        ],
      },
    });
    await tune(page, device, { wfm: 200_000 });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect(
      face(page, "readout")
        .getByText(/SDR-M4/)
        .first(),
    ).toBeVisible({ timeout: 60_000 });
  },
};

const ident: Scene = {
  id: "ident",
  title: "an unknown signal identified",
  settleSeconds: 14,
  shows: (page) => [face(page, "readout")],
  async stage(page) {
    const device = await recording(page, "pocsag_1200_240k");
    await stage(page, "Signal identification", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device } }, { x: 0, y: 0, w: 420, h: 160 }),
          channel("ch", "ident", { x: 540, y: 0, w: 420, h: 229 }),
          node("scope", { kind: "scope" }, { x: 0, y: 269, w: 960, h: 731 }),
          node("readout", { kind: "readout" }, { x: 1100, y: 0, w: 800, h: 560 }),
          node("log", { kind: "decoder_log", data: {} }, { x: 1100, y: 600, w: 800, h: 400 }),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["ch", "iq"]),
          wire(["ch", "events"], ["readout", "events"]),
          wire(["ch", "events"], ["log", "events"]),
        ],
      },
    });
    await tune(page, device, { ident: 0 });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect(
      face(page, "readout")
        .getByText(/confirmed/i)
        .first(),
    ).toBeVisible({ timeout: 60_000 });
  },
};

const atv: Scene = {
  id: "atv",
  title: "analogue television",
  settleSeconds: 24,
  shows: (page) => [face(page, "video").locator("canvas")],
  async stage(page) {
    const device = await recording(page, "atv_ccir625_2m4");
    await stage(page, "Amateur television", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device } }, { x: 0, y: 0, w: 420, h: 160 }),
          node("scope", { kind: "scope" }, { x: 540, y: 0, w: 1360, h: 360 }),
          channel("ch", "atv", { x: 540, y: 400, w: 460, h: 433 }),
          node("video", { kind: "video" }, { x: 1140, y: 400, w: 760, h: 596 }),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["ch", "iq"]),
          wire(["ch", "video"], ["video", "video"]),
        ],
      },
    });
    await tune(page, device, { atv: 200_000 });
    await amend(page, device, "atv", (open) => {
      const params = open.settings.params;
      if (params.type !== "atv") {
        throw new Error("an ATV channel");
      }
      return {
        params: paramsWith(params.type, {
          ...params.settings,
          rate_hz: ATV_RECORDING_RATE_HZ,
          interlace: true,
        }),
      };
    });
    await fitForCapture(page);
  },
  async ready(page) {
    const video = face(page, "video");
    await expect(video.locator("canvas")).toBeVisible({ timeout: 60_000 });
    await expect(video).toContainText(/Picture\s*\d+\s*×\s*\d+/, { timeout: 60_000 });
  },
};

const rack: Scene = {
  id: "rack",
  title: "three receivers in one rack",
  settleSeconds: 0,
  shows: (page) => [
    sstvPicture(rackSlot(page, "video")),
    rackSlot(page, "video").locator("canvas"),
    rackSlot(page, "map").locator("canvas").first(),
    rackSlot(page, "log"),
  ],
  async stage(page) {
    const aisDevice = await recording(page, "ais_position_240k");
    const pocsagDevice = await recording(page, "pocsag_1200_240k");
    const sstvDevice = await recording(page, "sstv_robot36_48k");
    await stage(page, "Watch desk", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node(
            "sea",
            { kind: "device", data: { device: aisDevice } },
            { x: 0, y: 0, w: 380, h: 290 },
          ),
          node(
            "pag",
            { kind: "device", data: { device: pocsagDevice } },
            { x: 0, y: 340, w: 380, h: 290 },
          ),
          node(
            "pic",
            { kind: "device", data: { device: sstvDevice } },
            { x: 0, y: 680, w: 380, h: 290 },
          ),
          channel("ch_ais", "ais", { x: 440, y: 0, w: 440, h: 204 }),
          channel("ch_pocsag", "pocsag", { x: 440, y: 340, w: 440, h: 262 }),
          channel("ch_sstv", "sstv", { x: 440, y: 680, w: 440, h: 300 }),
          node("scope", { kind: "scope" }, { x: 940, y: 0, w: 700, h: 300 }),
          node("map", { kind: "map" }, { x: 940, y: 340, w: 700, h: 300 }),
          node("log", { kind: "decoder_log", data: {} }, { x: 940, y: 680, w: 700, h: 300 }),
          node("video", { kind: "video" }, { x: 1700, y: 0, w: 700, h: 300 }),
        ],
        edges: [
          wire(["sea", "iq"], ["scope", "iq"]),
          wire(["sea", "iq"], ["ch_ais", "iq"]),
          wire(["pag", "iq"], ["ch_pocsag", "iq"]),
          wire(["pic", "iq"], ["ch_sstv", "iq"]),
          wire(["ch_ais", "events"], ["map", "events"]),
          wire(["ch_pocsag", "events"], ["log", "events"]),
          wire(["ch_sstv", "video"], ["video", "video"]),
        ],
      },
      rack: {
        slots: [
          slot("scope", { x: 0, y: 0, w: 8, h: 3 }),
          slot("map", { x: 8, y: 0, w: 4, h: 3 }),
          slot("log", { x: 0, y: 3, w: 8, h: 5 }),
          slot("video", { x: 8, y: 3, w: 4, h: 5 }),
        ],
      },
    });
    await tune(page, aisDevice, { ais: 25_000 });
    await tune(page, pocsagDevice, { pocsag: 50_000 });
    await tune(page, sstvDevice, { sstv: 4_000 });
    await showRack(page);
  },
  async ready(page) {
    await expect(sstvPicture(rackSlot(page, "video"))).toBeVisible({ timeout: 180_000 });
    await page.mouse.move(0, 0);
  },
  async settle(page) {
    await midScan(rackSlot(page, "video"));
  },
};

const dmr: Scene = {
  id: "dmr",
  title: "DMR digital voice call",
  speaker: "speaker",
  settleSeconds: 8,
  shows: (page) => [face(page, "log"), face(page, "scope").locator("canvas").first()],
  async stage(page) {
    const device = await recording(page, "dmr_call_48k");
    await stage(page, "Digital voice (DMR)", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device } }, { x: 0, y: 0, w: 420, h: 160 }),
          channel("ch", "dmr", { x: 540, y: 0, w: 440, h: 260 }),
          node("speaker", { kind: "speaker", data: {} }, { x: 1100, y: 0, w: 280, h: 204 }),
          node("scope", { kind: "scope" }, { x: 0, y: 200, w: 980, h: 660 }),
          node("log", { kind: "decoder_log", data: {} }, { x: 1100, y: 244, w: 760, h: 616 }),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["ch", "iq"]),
          wire(["ch", "audio"], ["speaker", "audio"]),
          wire(["ch", "events"], ["log", "events"]),
        ],
      },
    });
    await tune(page, device, { dmr: 0 });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect(face(page, "log").locator("tbody tr, [role='row']").first()).toBeVisible({
      timeout: 60_000,
    });
  },
};

const df: Scene = {
  id: "df",
  title: "direction finding and triangulation",
  settleSeconds: 10,
  shows: (page) => [face(page, "finder"), face(page, "map").locator("canvas").first()],
  async stage(page) {
    await stage(page, "Direction finding", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node(
            "site",
            { kind: "gps", data: { source: { type: "fixed", lat: 52.0, lon: 13.0 } } },
            { x: 0, y: 0, w: 320, h: 280 },
          ),
          node(
            "kraken",
            { kind: "device", data: { device: KRAKEN } },
            { x: 0, y: 320, w: 380, h: 640 },
          ),
          node("arr", { kind: "array", data: {} }, { x: 440, y: 0, w: 460, h: 620 }),
          node(
            "finder",
            { kind: "processor", data: { processor_type: "df", settings: {} } },
            { x: 960, y: 0, w: 380, h: 620 },
          ),
          node("tri", { kind: "triangulation", data: {} }, { x: 1400, y: 0, w: 400, h: 620 }),
          node("map", { kind: "map" }, { x: 440, y: 660, w: 1360, h: 480 }),
        ],
        edges: [
          ...laneWires("kraken", "arr", 5),
          wire(["site", "position"], ["arr", "position"]),
          wire(["arr", "array"], ["finder", "array"]),
          wire(["finder", "events"], ["tri", "events"]),
          wire(["tri", "events"], ["map", "events"]),
          wire(["finder", "events"], ["map", "events"]),
        ],
      },
    });
    await fitForCapture(page);
  },
  async ready(page) {
    const finder = face(page, "finder");
    await expect
      .poll(async () => numbers(await readout(finder, "Bearing").textContent()).length, {
        timeout: 60_000,
      })
      .toBeGreaterThan(0);
  },
};

const radar: Scene = {
  id: "radar",
  title: "passive radar range-Doppler",
  settleSeconds: 10,
  shows: (page) => [face(page, "radar"), face(page, "map").locator("canvas").first()],
  async stage(page) {
    await stage(page, "Passive radar", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node(
            "rx",
            { kind: "gps", data: { source: { type: "fixed", lat: 52.0, lon: 13.0 } } },
            { x: 0, y: 0, w: 320, h: 280 },
          ),
          node(
            "tx",
            { kind: "gps", data: { source: { type: "fixed", lat: 52.1, lon: 13.2 } } },
            { x: 0, y: 320, w: 320, h: 280 },
          ),
          node(
            "kraken",
            { kind: "device", data: { device: KRAKEN } },
            { x: 380, y: 0, w: 380, h: 640 },
          ),
          node("arr", { kind: "array", data: {} }, { x: 820, y: 0, w: 460, h: 620 }),
          node(
            "radar",
            { kind: "processor", data: { processor_type: "passive_radar", settings: {} } },
            { x: 1340, y: 0, w: 640, h: 740 },
          ),
          node("map", { kind: "map" }, { x: 820, y: 660, w: 1160, h: 480 }),
        ],
        edges: [
          ...laneWires("kraken", "arr", 5),
          wire(["rx", "position"], ["arr", "position"]),
          wire(["arr", "array"], ["radar", "array"]),
          wire(["tx", "position"], ["radar", "tx"]),
          wire(["radar", "events"], ["map", "events"]),
        ],
      },
    });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect
      .poll(() => face(page, "radar").locator("table tbody tr").count(), { timeout: 60_000 })
      .toBeGreaterThan(0);
  },
};

const monitor: Scene = {
  id: "monitor",
  title: "spectrum monitor watching a band",
  settleSeconds: 10,
  shows: (page) => [face(page, "scope").locator("canvas").first(), face(page, "monitor")],
  async stage(page) {
    await stage(page, "Spectrum monitor", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device: BAND } }, { x: 0, y: 0, w: 420, h: 236 }),
          node("monitor", { kind: "spectrum_monitor", data: {} }, { x: 500, y: 0, w: 460, h: 360 }),
          node("scope", { kind: "scope" }, { x: 0, y: 400, w: 960, h: 520 }),
          node("log", { kind: "decoder_log", data: {} }, { x: 1020, y: 0, w: 720, h: 920 }),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["monitor", "iq"]),
          wire(["monitor", "events"], ["log", "events"]),
        ],
      },
    });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect(face(page, "scope").getByText(/MHz/).first()).toBeVisible({ timeout: 60_000 });
  },
};

const satellite: Scene = {
  id: "satellite",
  title: "satellite pass tracking and Doppler control",
  settleSeconds: 6,
  shows: (page) => [face(page, "sat"), face(page, "map").locator("canvas").first()],
  async stage(page) {
    await stage(page, "Satellite pass", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node(
            "gps",
            { kind: "gps", data: { source: { type: "fixed", lat: 52.52, lon: 13.405 } } },
            { x: 0, y: 0, w: 320, h: 280 },
          ),
          node(
            "sat",
            { kind: "satellite", data: { tle: ISS_TLE, downlink_hz: 145_800_000 } },
            { x: 400, y: 0, w: 460, h: 480 },
          ),
          channel("ch", "nfm", { x: 940, y: 0, w: 440, h: 320 }),
          node("map", { kind: "map" }, { x: 940, y: 360, w: 720, h: 460 }),
        ],
        edges: [
          wire(["gps", "position"], ["sat", "position"]),
          wire(["sat", "control"], ["ch", "control"]),
          wire(["sat", "events"], ["map", "events"]),
        ],
      },
    });
    await fitForCapture(page);
  },
  async ready(page) {
    await expect(face(page, "ch").getByRole("button", { name: /Tuned by Satellite/ })).toBeVisible({
      timeout: 60_000,
    });
  },
};

const survey: Scene = {
  id: "survey",
  title: "signal survey mapping field strength",
  settleSeconds: 6,
  shows: (page) => [face(page, "survey"), face(page, "scope").locator("canvas").first()],
  async stage(page) {
    await stage(page, "Signal survey", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("dev", { kind: "device", data: { device: BAND } }, { x: 0, y: 0, w: 420, h: 236 }),
          node(
            "gps",
            { kind: "gps", data: { source: { type: "fixed", lat: 52.52, lon: 13.405 } } },
            { x: 0, y: 280, w: 420, h: 280 },
          ),
          node(
            "survey",
            { kind: "signal_map", data: { offset_hz: 0, bandwidth_hz: 12_500 } },
            { x: 500, y: 0, w: 460, h: 420 },
          ),
          node("scope", { kind: "scope" }, { x: 1020, y: 0, w: 760, h: 560 }),
        ],
        edges: [
          wire(["dev", "iq"], ["scope", "iq"]),
          wire(["dev", "iq"], ["survey", "iq"]),
          wire(["gps", "position"], ["survey", "position"]),
        ],
      },
    });
    await fitForCapture(page);
  },
  async ready(page) {
    const nodeFace = face(page, "survey");
    await expect(nodeFace.getByText("Ready")).toBeVisible({ timeout: 30_000 });
    await nodeFace.getByRole("button", { name: "Start survey" }).click();
    await expect(readout(nodeFace, "Cells")).toHaveText("1", { timeout: 15_000 });
  },
};

export const SCENES: Scene[] = [
  patch,
  spectrum,
  adsb,
  ais,
  sstv,
  pocsag,
  ft8,
  rds,
  ident,
  atv,
  rack,
];

export const DOCS_SCENES: Scene[] = [dmr, df, radar, monitor, satellite, survey];

export function scene(id: string): Scene {
  const found = [...SCENES, ...DOCS_SCENES].find((candidate) => candidate.id === id);
  if (found === undefined) {
    throw new Error(`no scene ${id}`);
  }
  return found;
}

import { expect, type Locator, test } from "@playwright/test";
import { WORKSPACE_SNAPSHOT_VERSION } from "../src/lib/limits";
import type { DeviceRef } from "../src/lib/types";
import { activate, face, fitPatch, node, stage, unstage, wire } from "./canvas";

const BAND: DeviceRef = { backend: "virtual", key: "band" };
const SOME_SIGNAL = 8;

interface Painted {
  colours: number;
  newest: string;
}

/** What `canvas` holds: how many colours, and its top row, where a waterfall puts each new one. */
function painted(canvas: Locator): Promise<Painted> {
  return canvas.evaluate((element) => {
    const plot = element as HTMLCanvasElement;
    const context = plot.getContext("2d");
    if (context === null || plot.width === 0 || plot.height === 0) {
      return { colours: 0, newest: "" };
    }
    const { data } = context.getImageData(0, 0, plot.width, plot.height);
    const seen = new Set<number>();
    for (let at = 0; at < data.length; at += 4) {
      seen.add(new DataView(data.buffer).getUint32(at));
    }
    return { colours: seen.size, newest: data.slice(0, plot.width * 4).join() };
  });
}

test.beforeEach(async ({ page }) => {
  await stage(page, "Live plots", {
    version: WORKSPACE_SNAPSHOT_VERSION,
    graph: {
      nodes: [
        node("dev", { kind: "device", data: { device: BAND } }, { x: 0, y: 0, w: 420, h: 236 }),
        node(
          "ch",
          { kind: "channel", data: { channel_type: "nfm" } },
          { x: 0, y: 280, w: 420, h: 331 },
        ),
        node("scope", { kind: "scope" }, { x: 540, y: 0, w: 640, h: 400 }),
      ],
      edges: [wire(["dev", "iq"], ["scope", "iq"]), wire(["dev", "iq"], ["ch", "iq"])],
    },
  });
  await fitPatch(page);
});

test.afterEach(({ request }) => unstage(request));

test("the scope keeps adding rows of the band to its waterfall", async ({ page }) => {
  const scope = face(page, "scope");
  await expect(scope.getByText(/MHz/).first()).toBeVisible();
  const waterfall = scope.locator("canvas").nth(1);

  await expect.poll(async () => (await painted(waterfall)).colours).toBeGreaterThan(SOME_SIGNAL);
  await expect(scope.getByText(/waterfall unavailable/)).toHaveCount(0);

  const { newest } = await painted(waterfall);
  await expect.poll(async () => (await painted(waterfall)).newest).not.toBe(newest);
});

test("a channel's baseband spectrum reaches the inspector chart", async ({ page }) => {
  await activate(face(page, "ch"));
  const inspector = page.getByRole("complementary", { name: "Inspector" });
  const chart = inspector.locator("canvas").last();
  await inspector
    .getByRole("group", { name: "Baseband view" })
    .getByRole("button", { name: "Spectrum" })
    .click();

  await expect.poll(async () => (await painted(chart)).colours).toBeGreaterThan(SOME_SIGNAL);
});

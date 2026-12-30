import { copyFile } from "node:fs/promises";
import { expect, test } from "@playwright/test";
import { WORKSPACE_SNAPSHOT_VERSION } from "../src/lib/limits";
import { face, fitPatch, node, port, stage, unstage, wire } from "./canvas";

const TONE = "../crates/codec/src/file/fixtures/tone.mp3";

test.afterEach(({ request }) => unstage(request));

test("an uploaded sound file plays from its node", async ({ page }) => {
  await stage(page, "Audio file", {
    version: WORKSPACE_SNAPSHOT_VERSION,
    graph: {
      nodes: [
        node("player", { kind: "audio_file", data: {} }, { x: 0, y: 0, w: 320, h: 180 }),
        node("speaker", { kind: "speaker", data: {} }, { x: 420, y: 0, w: 280, h: 180 }),
      ],
      edges: [wire(["player", "audio"], ["speaker", "audio"])],
    },
  });
  await fitPatch(page);
  const player = face(page, "player");
  await expect(port(player, "audio")).toBeVisible();
  await expect(player.getByRole("button", { name: "Play", exact: true })).toBeDisabled();

  await player.locator("input[type=file]").setInputFiles(TONE);
  await expect(player.getByText(/^tone.*\.wav$/)).toBeVisible();
  await expect(player.getByText("0:00 / 0:00")).toBeVisible();

  await player.getByText("Loop", { exact: true }).click();
  await page.getByRole("option", { name: "On" }).click();
  await player.getByRole("button", { name: "Play", exact: true }).click();
  await expect(player.getByRole("button", { name: "Pause", exact: true })).toBeVisible();
  await player.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(player.getByRole("button", { name: "Play", exact: true })).toBeVisible();
});

test("a long file name stays inside its node", async ({ page }, testInfo) => {
  await stage(page, "Long audio file", {
    version: WORKSPACE_SNAPSHOT_VERSION,
    graph: {
      nodes: [node("player", { kind: "audio_file", data: {} }, { x: 0, y: 0, w: 320, h: 180 })],
      edges: [],
    },
  });
  await fitPatch(page);
  const player = face(page, "player");
  const long = testInfo.outputPath(`${"long_name_".repeat(8)}.mp3`);
  await copyFile(TONE, long);
  await player.locator("input[type=file]").setInputFiles(long);
  await expect(player.getByText(/^long_name_.*\.wav$/)).toBeVisible();

  const chip = player.getByRole("button", { name: "The file of the audio library it plays" });
  const upload = player.getByRole("button", { name: "Upload audio" });
  const chipBox = await chip.boundingBox();
  const uploadBox = await upload.boundingBox();
  if (chipBox === null || uploadBox === null) {
    throw new Error("a file chip beside an upload button");
  }
  expect(chipBox.x + chipBox.width).toBeLessThanOrEqual(uploadBox.x);
  await player.screenshot({ path: testInfo.outputPath("face.png") });

  await chip.click();
  const list = page.getByRole("listbox", { name: "The file of the audio library it plays" });
  await expect(list).toBeVisible();
  expect(await list.evaluate((box) => box.scrollWidth - box.clientWidth)).toBe(0);
  await page.screenshot({ path: testInfo.outputPath("list.png") });
});

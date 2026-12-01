import { expect, type Locator, type Page, test } from "@playwright/test";
import { WORKSPACE_SNAPSHOT_VERSION } from "../src/lib/limits";
import { activate, face, fitPatch, node, stage, unstage, viewSettled } from "./canvas";

const MOVE_SETTLED_MS = 500;

interface Frame {
  x: number;
  y: number;
  width: number;
  height: number;
}

async function frame(control: Locator): Promise<Frame> {
  await expect(control).toBeVisible();
  const box = await control.boundingBox();
  if (box === null) {
    throw new Error("a control with a box");
  }
  return box;
}

async function openLibrary(page: Page, section: string): Promise<void> {
  await page.goto("/");
  await page.getByRole("button", { name: "Library" }).click();
  await page.getByRole("tab", { name: section }).click();
}

async function pick(page: Page, control: Locator, option: string): Promise<void> {
  await control.click();
  await page.getByRole("option", { name: option, exact: true }).click();
  await expect(control).toHaveText(option);
}

test("the Bands settings line up and the Ruler keeps its width", async ({ page }) => {
  await openLibrary(page, "Bands");
  const region = page.getByLabel("Band plan region");
  const ruler = page.getByLabel("Draw the ruler on every scope");
  const [regionBox, on] = [await frame(region), await frame(ruler)];
  expect(on.y).toBe(regionBox.y);
  expect(on.height).toBe(regionBox.height);
  expect(on.x).toBeGreaterThan(regionBox.x + regionBox.width);

  const shown = (await ruler.innerText()).trim();
  const other = shown === "On" ? "Off" : "On";
  await pick(page, ruler, other);
  expect((await frame(ruler)).width).toBe(on.width);
  await pick(page, ruler, shown);
});

test("Write to radio stands level with Read radio", async ({ page }) => {
  await openLibrary(page, "Tools");
  await page.getByRole("button", { name: /Radio programmer/ }).click();
  const read = await frame(page.getByRole("button", { name: "Read radio" }));
  const write = await frame(page.getByRole("button", { name: "Write to radio" }));
  expect(write.y).toBe(read.y);
  expect(write.height).toBe(read.height);
});

test.describe("the inspector on a 1280 px window", () => {
  test.use({ viewport: { width: 1280, height: 800 } });

  test.beforeEach(async ({ page }) => {
    await stage(page, "Inspector reach", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [
          node("near", { kind: "scope" }, { x: 0, y: 0, w: 480, h: 312 }),
          node("far", { kind: "scope" }, { x: 600, y: 0, w: 480, h: 312 }),
        ],
        edges: [],
      },
    });
    await fitPatch(page);
  });

  test.afterEach(({ request }) => unstage(request));

  test("leaves the node it inspects its own controls, and the canvas where it was", async ({
    page,
  }) => {
    const near = face(page, "near");
    const far = face(page, "far");
    const home = [await frame(near), await frame(far)];

    await activate(far);
    const panel = await frame(page.getByRole("complementary", { name: "Inspector" }));
    for (const control of await far.locator("header").getByRole("button").all()) {
      const box = await frame(control);
      expect(box.x + box.width).toBeLessThanOrEqual(panel.x);
    }
    expect((await frame(far)).x).toBeGreaterThanOrEqual(0);

    await activate(near);
    expect(await frame(near)).toEqual(home[0]);

    await far.locator("header").click({ position: { x: 24, y: 12 } });
    await far.getByRole("button", { name: "Close inspector" }).click();
    await expect(page.getByRole("complementary", { name: "Inspector" })).toHaveCount(0);
    expect([await frame(near), await frame(far)]).toEqual(home);
  });

  test("a reload under the inspector opens on the operator's own view", async ({ page }) => {
    const near = face(page, "near");
    const far = face(page, "far");
    const home = [await frame(near), await frame(far)];

    await activate(far);
    expect((await frame(far)).x).toBeLessThan(home[1]?.x ?? 0);
    await page.waitForTimeout(MOVE_SETTLED_MS);
    await page.reload();

    await expect(page.getByRole("complementary", { name: "Inspector" })).toHaveCount(0);
    await viewSettled(page);
    expect([await frame(near), await frame(far)]).toEqual(home);
  });
});

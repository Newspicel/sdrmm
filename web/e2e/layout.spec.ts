import { expect, type Locator, type Page, test } from "@playwright/test";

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

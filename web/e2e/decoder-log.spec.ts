import { expect, type Locator, type Page, test } from "@playwright/test";
import { DECODER_LOG_ROWS, WORKSPACE_SNAPSHOT_VERSION } from "../src/lib/limits";
import type { DecoderLogEntry, DecoderLogGroup, WorkspaceSnapshot } from "../src/lib/types";

/** Room below the row limit, so landing live rows still count up. */
const STORED = DECODER_LOG_ROWS - 500;
const GROUPS = 3000;
const DRAWN_MAX = 200;
const ROW_PX = 24;

function entry(index: number, at: number, monitor: string): DecoderLogEntry {
  const summary = `Stored row ${index}`;
  const station = `ST${index}`;
  return {
    id: index,
    at: new Date(at).toISOString(),
    channel: 0,
    device_set: 0,
    event: { kind: "transmission", data: {} },
    freq_hz: 100e6 + (index % 50) * 12_500,
    kind: "transmission",
    node: monitor,
    station,
    summary,
    view: {
      summary,
      entity: station,
      fields: [{ key: "n", label: "Number", value: { type: "text", value: String(index) } }],
    },
  };
}

function storedEntries(monitor: string): DecoderLogEntry[] {
  const oldest = Date.now() - 120_000;
  return Array.from({ length: STORED }, (_, i) => entry(i + 1, oldest - i * 1000, monitor));
}

function storedGroups(monitor: string): DecoderLogGroup[] {
  const oldest = Date.now() - 120_000;
  return Array.from({ length: GROUPS }, (_, i) => {
    const latest = entry(i + 1, oldest - i * 1000, monitor);
    return { count: 1 + (i % 7), first_at: latest.at, last_at: latest.at, latest };
  });
}

/** A virtual band feeding a spectrum monitor into the log, so live rows keep landing. */
async function stageLog(page: Page, data: Record<string, unknown>) {
  const suffix = Date.now();
  const ids = { radio: `radio-${suffix}`, monitor: `monitor-${suffix}`, log: `log-${suffix}` };
  const previous = await page.request.get("/api/workspaces").then((response) => response.json());
  const snapshot: WorkspaceSnapshot = {
    version: WORKSPACE_SNAPSHOT_VERSION,
    graph: {
      nodes: [
        {
          id: ids.radio,
          kind: "device",
          position: { x: 0, y: 0 },
          data: { device: { backend: "virtual", key: "band" } },
        },
        {
          id: ids.monitor,
          kind: "spectrum_monitor",
          position: { x: 380, y: 0 },
          data: { min_confidence: 0 },
        },
        {
          id: ids.log,
          kind: "decoder_log",
          position: { x: 760, y: 0 },
          data,
          size: { w: 620, h: 430 },
        },
      ],
      edges: [
        { from: { node: ids.radio, port: "iq" }, to: { node: ids.monitor, port: "iq" } },
        { from: { node: ids.monitor, port: "events" }, to: { node: ids.log, port: "events" } },
      ],
    },
  };
  const created = await page.request.post("/api/workspaces", {
    data: { name: `Decoder log test ${suffix}`, snapshot },
  });
  expect(created.ok()).toBe(true);
  const { id } = await created.json();
  expect((await page.request.post(`/api/workspaces/${id}/activate`, { data: {} })).ok()).toBe(true);
  const restore = async () => {
    await page.request.post(`/api/workspaces/${previous.active}/activate`, { data: {} });
    await page.request.delete(`/api/workspaces/${id}`);
  };
  return { ids, restore };
}

async function shown(log: Locator): Promise<number> {
  return Number(/Shown\s*(\d+)/.exec(await log.innerText())?.[1] ?? Number.NaN);
}

/** Waits until at least `more` live rows have landed in the log. */
async function landed(log: Locator, more: number): Promise<void> {
  const before = await shown(log);
  await expect.poll(() => shown(log), { timeout: 20_000 }).toBeGreaterThanOrEqual(before + more);
}

async function scrollTo(scroller: Locator, px: number): Promise<void> {
  await scroller.evaluate((element, top) => {
    element.scrollTop = top;
  }, px);
}

function rowNamed(log: Locator, text: string): Locator {
  return log.locator("tr[aria-expanded]").filter({ hasText: new RegExp(`${text}$`) });
}

async function topOf(row: Locator): Promise<number> {
  return row.evaluate((element) => element.getBoundingClientRect().top);
}

/** How far the row reaches past the canvas edge, so bringing it into view could move the canvas. */
async function overhang(row: Locator): Promise<number> {
  return row.evaluate((element) => {
    const canvas = element.closest(".react-flow");
    if (canvas === null) throw new Error("no canvas around the row");
    return element.getBoundingClientRect().right - canvas.getBoundingClientRect().right;
  });
}

/** Pans the canvas so `face` reaches past its right edge, as an operator leaves a face cut off. */
async function pushPastEdge(page: Page, face: Locator): Promise<void> {
  const box = await face.boundingBox();
  if (box === null) throw new Error("no face to push");
  await page.mouse.move(box.x + box.width / 2, box.y + box.height + 30);
  await page.mouse.wheel(-200, 0);
}

/** Where the canvas sits right after the row comes into view, before a frame could put it back. */
async function canvasScrollOnReveal(row: Locator): Promise<number[]> {
  return row.evaluate((element) => {
    const canvas = element.closest(".react-flow");
    if (canvas === null) throw new Error("no canvas around the row");
    element.scrollIntoView({ block: "center" });
    return [canvas.scrollLeft, canvas.scrollTop];
  });
}

/** The first row whose top shows under the sticky head. */
async function firstShown(scroller: Locator): Promise<string> {
  return scroller.evaluate((element) => {
    const head = element.querySelector("thead")?.getBoundingClientRect().bottom ?? 0;
    const rows = [...element.querySelectorAll("tr[aria-expanded]")];
    const row = rows.find((candidate) => candidate.getBoundingClientRect().top >= head - 0.5);
    return row?.lastElementChild?.textContent ?? "";
  });
}

test("windows thousands of log rows and keeps the reader's place", async ({ page }) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  const { ids, restore } = await stageLog(page, { limit: DECODER_LOG_ROWS });
  const entries = storedEntries(ids.monitor);
  await page.route(/\/api\/decoderlog\?/, (route) =>
    route.fulfill({ json: { entries, total: entries.length, dropped: 0 } }),
  );
  try {
    await page.goto("/");
    const log = page.locator(`.react-flow__node[data-id="${ids.log}"]`);
    const scroller = log.locator("div.overflow-auto:has(> table)");
    const rows = log.locator("tr[aria-expanded]");
    await expect(rowNamed(log, "Stored row 1")).toBeVisible({ timeout: 30_000 });
    await landed(log, 2);
    expect(await shown(log)).toBeGreaterThan(STORED);
    expect(await rows.count()).toBeLessThan(DRAWN_MAX);

    const newest = () => rows.first().locator("td").first().getAttribute("title");
    const before = Date.parse((await newest()) ?? "");
    await landed(log, 2);
    expect(await scroller.evaluate((element) => element.scrollTop)).toBe(0);
    expect(Date.parse((await newest()) ?? "")).toBeGreaterThan(before);

    await scrollTo(scroller, 2500 * ROW_PX);
    await expect.poll(() => firstShown(scroller)).toMatch(/^Stored row \d{4}$/);
    const held = rowNamed(log, await firstShown(scroller));
    const heldTop = await topOf(held);
    await landed(log, 3);
    expect(Math.abs((await topOf(held)) - heldTop)).toBeLessThan(2);
    expect(await rows.count()).toBeLessThan(DRAWN_MAX);

    const name = await firstShown(scroller);
    const picked = rowNamed(log, name);
    await picked.click();
    await expect(picked).toHaveAttribute("aria-expanded", "true");
    const detail = picked.locator("xpath=following-sibling::tr[1]");
    await expect(detail).toContainText("Number");
    await expect(detail).toContainText(name.replace("Stored row ", ""));
    const pickedTop = await topOf(picked);
    await landed(log, 2);
    expect(Math.abs((await topOf(picked)) - pickedTop)).toBeLessThan(2);

    await scrollTo(scroller, 4500 * ROW_PX);
    await expect.poll(() => firstShown(scroller)).not.toBe(name);
    await expect(picked).toHaveAttribute("aria-expanded", "true");
    expect(await rows.count()).toBeLessThan(DRAWN_MAX);
    await scrollTo(scroller, 0);
    await pushPastEdge(page, log);
    await expect.poll(() => overhang(picked)).toBeGreaterThan(0);
    expect(await canvasScrollOnReveal(picked)).toEqual([0, 0]);
    await expect(detail).toBeInViewport();

    const head = log.locator("th").nth(1);
    const narrow = (await head.boundingBox())?.width ?? 0;
    const handle = log.getByRole("separator", { name: "Resize Kind column" });
    const box = await handle.boundingBox();
    if (box === null) throw new Error("no Kind column handle");
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width / 2 + 60, box.y + box.height / 2, { steps: 4 });
    await page.mouse.up();
    const cell = picked.locator("td").nth(1);
    const headWidth = (await head.boundingBox())?.width ?? 0;
    expect(headWidth).toBeGreaterThan(narrow + 30);
    expect(Math.abs(((await cell.boundingBox())?.width ?? 0) - headWidth)).toBeLessThan(1);
    expect(errors).toEqual([]);
  } finally {
    await restore();
  }
});

test("windows the grouped view", async ({ page }) => {
  test.setTimeout(60_000);
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  const { ids, restore } = await stageLog(page, { group: "station" });
  const groups = storedGroups(ids.monitor);
  await page.route(/\/api\/decoderlog\/groups\/station\?/, (route) =>
    route.fulfill({ json: { groups, total: groups.length, dropped: 0 } }),
  );
  try {
    await page.goto("/");
    const log = page.locator(`.react-flow__node[data-id="${ids.log}"]`);
    const scroller = log.locator("div.overflow-auto:has(> table)");
    const rows = log.locator("tr[aria-expanded]");
    await expect(rows.first()).toContainText("ST1", { timeout: 30_000 });
    expect(await rows.count()).toBeLessThan(DRAWN_MAX);
    await scrollTo(scroller, 1500 * ROW_PX);
    await expect.poll(() => firstShown(scroller)).toMatch(/^Stored row \d{4}$/);
    const name = await firstShown(scroller);
    const picked = rowNamed(log, name);
    await picked.click();
    await expect(picked).toHaveAttribute("aria-expanded", "true");
    await expect(picked.locator("xpath=following-sibling::tr[1]")).toContainText(
      name.replace("Stored row ", ""),
    );
    expect(await rows.count()).toBeLessThan(DRAWN_MAX);
    expect(errors).toEqual([]);
  } finally {
    await restore();
  }
});

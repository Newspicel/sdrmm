import { expect, test } from "@playwright/test";
import { WORKSPACE_SNAPSHOT_VERSION } from "../src/lib/limits";
import { activate, face, fitPatch, node, stage, unstage } from "./canvas";

test.afterEach(({ request }) => unstage(request));

test("a scan takes typed frequencies and a copied bookmark group", async ({ page, request }) => {
  const created = await request.post("/api/bookmarks", {
    data: { label: "Tower", freq_hz: 118_100_000, group: "Airband" },
  });
  expect(created.ok()).toBe(true);
  const bookmark: { id: number } = await created.json();
  try {
    await stage(page, "Scanner list", {
      version: WORKSPACE_SNAPSHOT_VERSION,
      graph: {
        nodes: [node("scan", { kind: "scanner", data: {} }, { x: 0, y: 0, w: 360, h: 260 })],
        edges: [],
      },
    });
    await fitPatch(page);
    await activate(face(page, "scan"));
    const inspector = page.getByRole("complementary", { name: "Inspector" });
    await inspector.getByRole("textbox", { name: "Add channels" }).fill("145.5 146.52");
    await inspector.getByRole("button", { name: "Add to channels" }).click();
    await expect(inspector.getByText("146.52", { exact: false }).first()).toBeVisible();
    await inspector.getByRole("button", { name: "Copy bookmark group" }).click();
    await expect(inspector.getByText("118.1", { exact: false }).first()).toBeVisible();
    await expect(inspector.getByRole("button", { name: "Copy bookmark group" })).toBeDisabled();
  } finally {
    await request.delete(`/api/bookmarks/${bookmark.id}`);
  }
});

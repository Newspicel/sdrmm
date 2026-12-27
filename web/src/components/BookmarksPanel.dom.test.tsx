import { describe, expect, it } from "vitest";
import { WorkspaceProvider } from "../canvas/context";
import type { TuneTarget } from "../canvas/libraryTarget";
import type { Bookmark } from "../lib/types";
import { button, click, input, render, type, waitFor, withQueries } from "../test/dom";
import { stubWorkspace } from "../test/faceHarness";
import { fakeServer } from "../test/fakeServer";
import { deviceSet } from "../test/fixtures";
import { BookmarksPanel } from "./BookmarksPanel";

const LIST = "GET /api/bookmarks";
const SAVE = "POST /api/bookmarks";

const TARGET: TuneTarget = {
  kind: "device",
  node: "dev",
  set: deviceSet({ settings: { center_hz: 118_100_000 } }),
};

async function panel(bookmarks: Bookmark[] = []) {
  const server = fakeServer({ [LIST]: () => bookmarks, [SAVE]: () => ({ id: 1 }) });
  const { container } = await render(
    withQueries(
      <WorkspaceProvider value={stubWorkspace({ graph: { nodes: [], edges: [] }, resolved: null })}>
        <BookmarksPanel target={TARGET} />
      </WorkspaceProvider>,
    ),
  );
  return { container, server };
}

describe("BookmarksPanel", () => {
  it("saves the trimmed group and keeps it for the next bookmark", async () => {
    const { container, server } = await panel();
    await type(input(container, "Bookmark label"), "Tower");
    await type(input(container, "Bookmark group"), " airband ");
    await click(button(container, "Save"));
    await waitFor(() => expect(input(container, "Bookmark label").value).toBe(""));
    expect(await server.requests(SAVE)[0]?.json()).toEqual({
      freq_hz: 118_100_000,
      label: "Tower",
      mode: null,
      group: "airband",
    });
    expect(input(container, "Bookmark group").value).toBe(" airband ");
  });

  it("saves an empty group as none", async () => {
    const { container, server } = await panel();
    await type(input(container, "Bookmark label"), "Tower");
    await click(button(container, "Save"));
    await waitFor(() => expect(server.calls(SAVE)).toBe(1));
    expect(await server.requests(SAVE)[0]?.json()).toMatchObject({ group: null });
  });

  it("lists bookmarks under their group", async () => {
    const { container } = await panel([
      { id: 1, label: "Loose", freq_hz: 100_000_000 },
      { id: 2, label: "Tower", freq_hz: 118_100_000, group: "airband" },
    ]);
    await waitFor(() => expect(container.querySelectorAll("section")).toHaveLength(2));
    const [airband, ungrouped] = [...container.querySelectorAll("section")];
    expect(airband?.querySelector("header")?.textContent).toBe("airband");
    expect(airband?.textContent).toContain("Tower");
    expect(ungrouped?.querySelector("header")?.textContent).toBe("Ungrouped");
    expect(ungrouped?.textContent).toContain("Loose");
  });
});

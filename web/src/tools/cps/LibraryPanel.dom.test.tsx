import { describe, expect, it, vi } from "vitest";
import type { CpsCodeplugInfo } from "../../lib/types";
import { button, click, render, waitFor, withQueries } from "../../test/dom";
import { fakeServer } from "../../test/fakeServer";
import { LibraryPanel, type Opened } from "./LibraryPanel";

const LIBRARY = "GET /api/cps/library";
const OPEN: Opened = { kind: "codeplug", id: 3 };
const DELETE = "DELETE /api/cps/codeplugs/3";

const CODEPLUG: CpsCodeplugInfo = {
  id: 3,
  name: "Club net",
  model_id: "anytone-d890uv",
  created_at: "2026-08-23T00:00:00Z",
  updated_at: "2026-08-23T00:00:00Z",
  counts: { channels: 4, contacts: 2, group_lists: 0, radio_ids: 1, scan_lists: 0, zones: 1 },
};

function server(remove: () => unknown) {
  return fakeServer({
    "GET /api/cps/models": () => ({ models: [] }),
    [LIBRARY]: () => ({ codeplugs: [CODEPLUG], devices: [], groups: [], users: [] }),
    [DELETE]: remove,
  });
}

async function removeCodeplug(container: HTMLElement): Promise<void> {
  await waitFor(() => expect(container.textContent).toContain("Club net"));
  await click(button(container, "Remove Club net"));
  await click(button(container, "Confirm remove Club net"));
}

describe("LibraryPanel", () => {
  it("clears the selection and refreshes the library when the open codeplug is removed", async () => {
    const api = server(() => new Response(null, { status: 204 }));
    const onOpen = vi.fn();
    const panel = await render(withQueries(<LibraryPanel opened={OPEN} onOpen={onOpen} />));
    await removeCodeplug(panel.container);
    await waitFor(() => expect(api.calls(LIBRARY)).toBe(2));
    expect(api.calls(DELETE)).toBe(1);
    expect(onOpen).toHaveBeenCalledExactlyOnceWith(null);
  });

  it("keeps the selection when another codeplug is removed", async () => {
    const api = server(() => new Response(null, { status: 204 }));
    const onOpen = vi.fn();
    const panel = await render(
      withQueries(<LibraryPanel opened={{ kind: "codeplug", id: 9 }} onOpen={onOpen} />),
    );
    await removeCodeplug(panel.container);
    await waitFor(() => expect(api.calls(LIBRARY)).toBe(2));
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("shows why a removal failed", async () => {
    server(() => Response.json({ error: "codeplug in use" }, { status: 409 }));
    const onOpen = vi.fn();
    const panel = await render(withQueries(<LibraryPanel opened={OPEN} onOpen={onOpen} />));
    await removeCodeplug(panel.container);
    await waitFor(() => expect(panel.container.textContent).toContain("codeplug in use"));
    expect(onOpen).not.toHaveBeenCalled();
  });
});

import type { QueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { describe, expect, it } from "vitest";
import { BOOKMARKS_KEY } from "../lib/api";
import type { Bookmark, ScanSettings } from "../lib/types";
import {
  button,
  click,
  input,
  render,
  testQueryClient,
  type,
  update,
  waitFor,
  withQueries,
} from "../test/dom";
import { type FakeServer, fakeServer } from "../test/fakeServer";
import { ChipRows } from "./face/Chips";
import { ScanSetup } from "./ScannerPanel";

const LIST = "GET /api/bookmarks";

const AIRBAND: Bookmark[] = [
  { id: 1, label: "Tower", freq_hz: 118_100_000, group: "airband" },
  { id: 2, label: "Ground", freq_hz: 121_700_000, group: "airband" },
];

interface Setup {
  container: HTMLElement;
  client: QueryClient;
  server: FakeServer;
  settings: () => ScanSettings;
}

async function setup(initial: ScanSettings, bookmarks: Bookmark[] = []): Promise<Setup> {
  const server = fakeServer({ [LIST]: () => bookmarks });
  const client = testQueryClient();
  const saved = { settings: initial };
  function Harness() {
    const [settings, setSettings] = useState(initial);
    return (
      <ChipRows>
        <ScanSetup
          settings={settings}
          onSettings={(next) => {
            saved.settings = next;
            setSettings(next);
          }}
          plan={null}
          firmwareSweep={false}
        />
      </ChipRows>
    );
  }
  const { container } = await render(withQueries(<Harness />, client));
  await waitFor(() => expect(client.getQueryData(BOOKMARKS_KEY)).toEqual(bookmarks));
  return { container, client, server, settings: () => saved.settings };
}

describe("ScanSetup channels", () => {
  it("shows the field and the group row with nothing listed", async () => {
    const { container } = await setup({});
    expect(input(container, "Add channels").value).toBe("");
    expect(button(container, "Bookmark group").textContent).toContain("None");
    expect(button(container, "Copy bookmark group").disabled).toBe(true);
    expect(button(container, "Clear channels").disabled).toBe(true);
  });

  it("adds several frequencies at once and empties the field", async () => {
    const { container, settings } = await setup({});
    await type(input(container, "Add channels"), "145.5 146.52");
    await click(button(container, "Add to channels"));
    expect(settings().frequencies).toEqual([145_500_000, 146_520_000]);
    expect(input(container, "Add channels").value).toBe("");
  });

  it("marks text it cannot read and adds none of it", async () => {
    const initial: ScanSettings = {};
    const { container, settings } = await setup(initial);
    const field = input(container, "Add channels");
    await type(field, "145.5 abc");
    expect(field.getAttribute("aria-invalid")).toBe("true");
    expect(button(container, "Add to channels").disabled).toBe(true);
    await update(() =>
      field.form?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })),
    );
    expect(field.value).toBe("145.5 abc");
    expect(settings()).toBe(initial);
  });

  it("clears the list", async () => {
    const { container, settings } = await setup({ frequencies: [145_500_000] });
    await click(button(container, "Clear channels"));
    expect(settings().frequencies).toEqual([]);
  });

  it("adds to priority alone", async () => {
    const initial: ScanSettings = { frequencies: [145_500_000] };
    const { container, settings } = await setup(initial);
    await type(input(container, "Add priority"), "156.8");
    await click(button(container, "Add to priority"));
    expect(settings()).toEqual({ ...initial, priority: [156_800_000] });
  });
});

describe("ScanSetup bookmark group", () => {
  it("copies a group once and does not follow it", async () => {
    const { container, client, server, settings } = await setup(
      { frequencies: [145_500_000, 118_100_000] },
      AIRBAND,
    );
    const copy = () => button(container, "Copy bookmark group");
    await waitFor(() => expect(copy().disabled).toBe(false));
    await click(copy());
    const copied = settings();
    expect(copied.frequencies).toEqual([118_100_000, 121_700_000, 145_500_000]);
    expect(copy().disabled).toBe(true);

    const added = { id: 3, label: "Guard", freq_hz: 121_500_000, group: "airband" };
    server.route(LIST, () => [...AIRBAND, added]);
    await update(() => client.invalidateQueries({ queryKey: BOOKMARKS_KEY }));
    await waitFor(() => expect(copy().disabled).toBe(false));
    expect(settings()).toBe(copied);
  });
});

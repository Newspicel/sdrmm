import { describe, expect, it, vi } from "vitest";
import type { Codeplug } from "../../lib/types";
import { button, click, input, render, type, update } from "../../test/dom";
import { CodeplugView } from "./CodeplugView";
import { CODEPLUG as FULL, MODEL } from "./settings.fixture";

const CODEPLUG: Codeplug = {
  version: 1,
  channels: [
    { name: "PMR 1", rx_hz: 446_006_250, tx_hz: 446_006_250, mode: "fm" },
    { name: "Team", rx_hz: 446_100_000, tx_hz: 446_100_000, mode: "dmr", color_code: 5 },
  ],
  keys: [{ name: "Team", kind: "arc4", id: 137, key: "0102030405" }],
};

const VIEW = { models: [MODEL], modelId: "radio" };

async function commit(field: HTMLInputElement, text: string): Promise<void> {
  await type(field, text);
  await update(() => field.dispatchEvent(new FocusEvent("focusout", { bubbles: true })));
}

describe("CodeplugView", () => {
  it("saves an edit of the picked channel and refuses one out of range", async () => {
    const onSave = vi.fn();
    const { container } = await render(
      <CodeplugView {...VIEW} codeplug={CODEPLUG} onSave={onSave} />,
    );
    await click(button(container, "Team"));
    await commit(input(container, "Color code"), "16");
    expect(onSave).not.toHaveBeenCalled();
    expect(input(container, "Color code").value).toBe("5");
    await commit(input(container, "Color code"), "7");
    expect(onSave).toHaveBeenCalledOnce();
    expect(onSave.mock.calls[0]?.[0].channels[1]).toMatchObject({ name: "Team", color_code: 7 });
  });

  it("keeps a key hidden until asked", async () => {
    const { container } = await render(
      <CodeplugView {...VIEW} codeplug={CODEPLUG} onSave={vi.fn()} />,
    );
    await click(button(container, "Keys"));
    expect(input(container, "Key of Team").type).toBe("password");
    expect(container.textContent).not.toContain("0102030405");
    await click(button(container, "Show"));
    expect(input(container, "Key of Team").type).toBe("text");
  });

  it("lays the settings out from what the radio has", async () => {
    const onSave = vi.fn();
    const { container } = await render(<CodeplugView {...VIEW} codeplug={FULL} onSave={onSave} />);
    await click(button(container, "Settings"));
    expect(container.textContent).toContain("Key 1");
    await click(button(container, "Sound"));
    expect(input(container, "Delay").placeholder).toBe("As on radio");
    await commit(input(container, "Delay"), "9");
    expect(onSave).not.toHaveBeenCalled();
    await commit(input(container, "Delay"), "1.5");
    expect(onSave.mock.calls[0]?.[0].radio_settings.radio.values).toEqual({
      home: "Home",
      key_1: 7,
      start: ["Lake"],
      delay: 15,
    });
  });

  it("finds a setting in any section", async () => {
    const { container } = await render(<CodeplugView {...VIEW} codeplug={FULL} onSave={vi.fn()} />);
    await click(button(container, "Settings"));
    await type(input(container, "Find a setting"), "beacon");
    expect(input(container, "Beacon")).toBeTruthy();
    expect(container.textContent).not.toContain("Key 1");
  });

  it("narrows the channels by search and picks with the arrow keys", async () => {
    const { container } = await render(
      <CodeplugView {...VIEW} codeplug={CODEPLUG} onSave={vi.fn()} />,
    );
    const names = () =>
      [...container.querySelectorAll("[data-entry]")].map((entry) => entry.textContent);
    expect(names()).toEqual(["PMR 1", "Team"]);
    await update(() =>
      container
        .querySelector("[data-entry]")
        ?.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })),
    );
    expect(input(container, "Name").value).toBe("Team");
    await type(input(container, "Find a channel"), "446.00625 fm");
    expect(names()).toEqual(["PMR 1"]);
  });

  it("moves the transmit frequency with the shift", async () => {
    const onSave = vi.fn();
    const { container } = await render(
      <CodeplugView {...VIEW} codeplug={CODEPLUG} onSave={onSave} />,
    );
    await commit(input(container, "Shift MHz"), "-7.6");
    expect(onSave.mock.calls[0]?.[0].channels[0].tx_hz).toBe(438_406_250);
  });

  it("adds a channel, and renames one in its zones too", async () => {
    const onSave = vi.fn();
    const { container } = await render(<CodeplugView {...VIEW} codeplug={FULL} onSave={onSave} />);
    await click(button(container, "Add"));
    expect(onSave.mock.calls[0]?.[0].channels).toHaveLength(3);
    await click(button(container, "Team"));
    await commit(input(container, "Name"), "Ops");
    expect(onSave.mock.calls[1]?.[0].zones[0].channels_a).toEqual(["Ops", "PMR"]);
  });
});

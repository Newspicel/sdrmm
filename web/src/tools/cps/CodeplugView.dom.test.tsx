import { describe, expect, it, vi } from "vitest";
import type { Codeplug } from "../../lib/types";
import { button, click, input, render, type, update } from "../../test/dom";
import { CodeplugView } from "./CodeplugView";

const CODEPLUG: Codeplug = {
  version: 1,
  channels: [
    { name: "PMR 1", rx_hz: 446_006_250, tx_hz: 446_006_250, mode: "fm" },
    { name: "Team", rx_hz: 446_100_000, tx_hz: 446_100_000, mode: "dmr", color_code: 5 },
  ],
  keys: [{ name: "Team", kind: "arc4", id: 137, key: "0102030405" }],
};

async function commit(field: HTMLInputElement, text: string): Promise<void> {
  await type(field, text);
  await update(() => field.dispatchEvent(new FocusEvent("focusout", { bubbles: true })));
}

describe("CodeplugView", () => {
  it("saves an edit of the picked channel and refuses one out of range", async () => {
    const onSave = vi.fn();
    const { container } = await render(<CodeplugView codeplug={CODEPLUG} onSave={onSave} />);
    await click(button(container, "Team"));
    await commit(input(container, "Color code"), "16");
    expect(onSave).not.toHaveBeenCalled();
    expect(input(container, "Color code").value).toBe("5");
    await commit(input(container, "Color code"), "7");
    expect(onSave).toHaveBeenCalledOnce();
    expect(onSave.mock.calls[0]?.[0].channels[1]).toMatchObject({ name: "Team", color_code: 7 });
  });

  it("keeps a key hidden until asked", async () => {
    const { container } = await render(<CodeplugView codeplug={CODEPLUG} onSave={vi.fn()} />);
    await click(button(container, "Keys"));
    expect(input(container, "Key of Team").type).toBe("password");
    expect(container.textContent).not.toContain("0102030405");
    await click(button(container, "Show"));
    expect(input(container, "Key of Team").type).toBe("text");
  });
});

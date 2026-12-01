import type { MouseEvent as ReactMouseEvent } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { FULL_VIEW, type SpectrumView } from "../../components/spectrumView";
import { renderHook, update } from "../../test/dom";
import type { FrameMeta } from "./scopeFeed";
import { useScopePicks } from "./scopePicks";

interface Props {
  active: boolean;
  meta: FrameMeta | null;
  view: SpectrumView;
}

const META: FrameMeta = {
  centerHz: 100_000_000,
  spanHz: 1_000_000,
  dbMin: -120,
  dbMax: 0,
  floorDb: -100,
};
const SHOWN: Props = { active: true, meta: META, view: FULL_VIEW };
const RETUNED: Props = { ...SHOWN, meta: { ...META, centerHz: 101_000_000 } };
const PICK = { hz: 100_250_000, offsetHz: 250_000 };

const plots: HTMLElement[] = [];

function plot(): HTMLDivElement {
  const made = document.body.appendChild(document.createElement("div"));
  made.innerHTML = '<canvas></canvas><button type="button" data-plot-chrome>Zoom</button>';
  made.getBoundingClientRect = () => new DOMRect(0, 0, 1000, 200);
  plots.push(made);
  return made;
}

function picks(props: Props = SHOWN) {
  const made = plot();
  const plotRef = { current: made };
  return renderHook((held: Props) => useScopePicks({ ...held, plotRef }), props).then((hook) => ({
    hook,
    plot: made,
  }));
}

function rightClick(target: Element | null) {
  const event = {
    target,
    clientX: 750,
    clientY: 50,
    preventDefault: vi.fn(),
    stopPropagation: vi.fn(),
  };
  return {
    event: event as unknown as ReactMouseEvent<HTMLDivElement>,
    taken: event.preventDefault,
  };
}

afterEach(() => {
  for (const made of plots.splice(0)) {
    made.remove();
  }
});

describe("useScopePicks", () => {
  it("opens the menu on the frequency under the pointer", async () => {
    const { hook } = await picks();
    await update(() => hook.current.openAt(750, 50));
    expect(hook.current.menu).toMatchObject({ pick: PICK, at: { x: 0.75, y: 0.25 } });
    await update(() => hook.current.closeMenu());
    expect(hook.current.menu).toBeNull();
  });

  it("opens on a right click on the plot, not on its chrome", async () => {
    const { hook, plot: made } = await picks();
    const chrome = rightClick(made.querySelector("button"));
    await update(() => hook.current.onContextMenu(chrome.event));
    expect(chrome.taken).not.toHaveBeenCalled();
    expect(hook.current.menu).toBeNull();
    const surface = rightClick(made.querySelector("canvas"));
    await update(() => hook.current.onContextMenu(surface.event));
    expect(surface.taken).toHaveBeenCalledOnce();
    expect(hook.current.menu?.pick).toEqual(PICK);
  });

  it("stays shut while inactive or before the first frame", async () => {
    const { hook, plot: made } = await picks({ ...SHOWN, active: false });
    const click = rightClick(made.querySelector("canvas"));
    await update(() => hook.current.onContextMenu(click.event));
    await update(() => hook.current.openAt(750, 50));
    expect(click.taken).not.toHaveBeenCalled();
    await hook.rerender({ ...SHOWN, meta: null });
    await update(() => hook.current.openAt(750, 50));
    expect(hook.current.menu).toBeNull();
  });

  it("hands the menu's frequency to the channel picker", async () => {
    const { hook } = await picks();
    await update(() => hook.current.openAt(750, 50));
    await update(() => hook.current.pickChannel());
    expect(hook.current.menu).toBeNull();
    expect(hook.current.picker).toEqual(PICK);
    await update(() => hook.current.closePicker());
    expect(hook.current.picker).toBeNull();
  });

  it("closes the menu for good when the view changes, also once it is back", async () => {
    const { hook } = await picks();
    await update(() => hook.current.openAt(750, 50));
    await hook.rerender(RETUNED);
    expect(hook.current.menu).toBeNull();
    await hook.rerender(SHOWN);
    expect(hook.current.menu).toBeNull();
  });

  it("closes the picker for good when the view changes, also once it is back", async () => {
    const { hook } = await picks();
    await update(() => hook.current.openAt(750, 50));
    await update(() => hook.current.pickChannel());
    await hook.rerender({ ...SHOWN, view: { start: 0.25, end: 0.75 } });
    expect(hook.current.picker).toBeNull();
    await hook.rerender(SHOWN);
    expect(hook.current.picker).toBeNull();
  });
});

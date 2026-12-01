import { type RefObject, useEffect, useRef } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { FULL_VIEW, panView, pinchView, type SpectrumView } from "../../components/spectrumView";
import type { ChannelInfo } from "../../lib/types";
import { render, update } from "../../test/dom";
import type { ScopeChannels } from "./scopeChannels";
import type { ScopeDisplay } from "./scopeDisplay";
import type { FrameMeta } from "./scopeFeed";
import { type ScopeGesture, useScopeGesture } from "./scopeGesture";

type Scene = Omit<Parameters<typeof useScopeGesture>[0], "plotRef" | "hoverRef">;

const WIDTH_PX = 1000;
const HOLD_MS = 500;
const ZOOMED: SpectrumView = { start: 0.25, end: 0.75 };
const META: FrameMeta = {
  centerHz: 100_000_000,
  spanHz: 1_000_000,
  dbMin: -120,
  dbMax: 0,
  floorDb: -100,
};
const VOICE = { id: 7, settings: { frequency_hz: 100_250_000 } } as ChannelInfo;

function Plot({
  scene,
  hoverRef,
  seen,
}: {
  scene: Scene;
  hoverRef: RefObject<number | null>;
  seen: (gesture: ScopeGesture) => void;
}) {
  const plotRef = useRef<HTMLDivElement | null>(null);
  const gesture = useScopeGesture({ ...scene, plotRef, hoverRef });
  useEffect(() => seen(gesture));
  return (
    <div
      ref={plotRef}
      data-plot
      onPointerDown={gesture.onPointerDown}
      onPointerMove={gesture.onPointerMove}
      onPointerUp={gesture.onPointerUp}
      onPointerCancel={gesture.onPointerCancel}
    >
      <canvas />
      <button type="button" data-plot-chrome>
        Zoom
      </button>
    </div>
  );
}

function scopeTuning(over: Partial<ScopeChannels> = {}): ScopeChannels {
  return {
    faces: new Map(),
    names: new Map(),
    owners: new Map(),
    locked: new Map(),
    heldChannel: () => false,
    selectedChannel: null,
    tunableChannel: null,
    centerHeld: false,
    selectChannel: vi.fn(),
    tuneChannel: vi.fn(),
    tuneCenter: vi.fn(),
    tuneTo: vi.fn(),
    onBandTune: vi.fn(),
    addChannelAt: vi.fn(),
    ...over,
  };
}

function part(container: Element, selector: string): HTMLElement {
  const found = container.querySelector<HTMLElement>(selector);
  if (found === null) {
    throw new Error(`the plot has no ${selector}`);
  }
  return found;
}

async function plotWith(over: Partial<Scene> & { view?: SpectrumView } = {}) {
  const { view = FULL_VIEW, ...rest } = over;
  const setView = vi.fn();
  const onHold = vi.fn<(clientX: number, clientY: number) => void>();
  const tuning = rest.tuning ?? scopeTuning();
  const scene: Scene = {
    active: true,
    meta: META,
    channels: [],
    levels: undefined,
    display: { view, setView } as unknown as ScopeDisplay,
    onHold,
    ...rest,
    tuning,
  };
  const hoverRef: RefObject<number | null> = { current: null };
  const held: { gesture?: ScopeGesture } = {};
  const seen = (gesture: ScopeGesture) => {
    held.gesture = gesture;
  };
  const { container } = await render(<Plot scene={scene} hoverRef={hoverRef} seen={seen} />);
  const plot = part(container, "[data-plot]");
  plot.getBoundingClientRect = () => new DOMRect(0, 0, WIDTH_PX, 200);
  return {
    surface: part(plot, "canvas"),
    chrome: part(plot, "button"),
    tuning,
    setView,
    onHold,
    hoverRef,
    shown: (): ScopeGesture => {
      if (held.gesture === undefined) {
        throw new Error("the plot rendered no gesture");
      }
      return held.gesture;
    },
  };
}

function send(target: Element, type: string, clientX: number, init: PointerEventInit = {}) {
  return update(() =>
    target.dispatchEvent(
      new PointerEvent(type, {
        bubbles: true,
        cancelable: true,
        button: 0,
        clientX,
        clientY: 10,
        pointerId: 1,
        pointerType: "mouse",
        ...init,
      }),
    ),
  );
}

function finger(pointerId: number): PointerEventInit {
  return { pointerId, pointerType: "touch" };
}

afterEach(() => vi.useRealTimers());

describe("useScopeGesture", () => {
  it("tunes the centre to a click", async () => {
    const { surface, tuning } = await plotWith();
    await send(surface, "pointerdown", 750);
    await send(surface, "pointerup", 750);
    expect(tuning.tuneCenter).toHaveBeenCalledExactlyOnceWith(100_250_000);
  });

  it("tunes the channel the scope follows to a click", async () => {
    const tuning = scopeTuning({ tunableChannel: 3 });
    const { surface } = await plotWith({ tuning });
    await send(surface, "pointerdown", 750);
    await send(surface, "pointerup", 750);
    expect(tuning.tuneChannel).toHaveBeenCalledExactlyOnceWith(3, 100_250_000);
    expect(tuning.tuneCenter).not.toHaveBeenCalled();
  });

  it("leaves a press on the plot's chrome alone", async () => {
    const { chrome, tuning } = await plotWith();
    await send(chrome, "pointerdown", 750);
    await send(chrome, "pointerup", 750);
    expect(tuning.tuneCenter).not.toHaveBeenCalled();
  });

  it("pans while a centre drag runs and commits it where it is let go", async () => {
    const { surface, tuning, shown } = await plotWith();
    await send(surface, "pointerdown", 500);
    await send(surface, "pointermove", 600);
    expect(shown().panning).toBe(true);
    await send(surface, "pointerup", 700);
    expect(shown().panning).toBe(false);
    expect(vi.mocked(tuning.tuneCenter).mock.calls).toEqual([[99_900_000], [99_800_000]]);
  });

  it("tunes nothing for a cancelled press", async () => {
    const { surface, tuning } = await plotWith();
    await send(surface, "pointerdown", 750);
    await send(surface, "pointercancel", 750);
    await send(surface, "pointerup", 750);
    expect(tuning.tuneCenter).not.toHaveBeenCalled();
  });

  it("drops a cancelled drag where it stood", async () => {
    const { surface, tuning, shown } = await plotWith();
    await send(surface, "pointerdown", 500);
    await send(surface, "pointermove", 600);
    await send(surface, "pointercancel", 700);
    expect(shown().panning).toBe(false);
    expect(tuning.tuneCenter).toHaveBeenCalledExactlyOnceWith(99_900_000);
  });

  it("pans a zoomed view in place of tuning", async () => {
    const { surface, tuning, setView } = await plotWith({ view: ZOOMED });
    await send(surface, "pointerdown", 500);
    await send(surface, "pointermove", 600);
    await send(surface, "pointerup", 600);
    expect(setView).toHaveBeenCalledExactlyOnceWith(panView(ZOOMED, -0.1));
    expect(tuning.tuneCenter).not.toHaveBeenCalled();
  });

  it("previews a dragged channel and tunes it where it is let go", async () => {
    const { surface, tuning, shown } = await plotWith({ channels: [VOICE] });
    await send(surface, "pointerdown", 750);
    expect(tuning.selectChannel).toHaveBeenCalledExactlyOnceWith(7);
    await send(surface, "pointermove", 800);
    expect(shown().preview).toEqual({ channel: 7, offsetHz: 300_000 });
    await send(surface, "pointerup", 800);
    expect(shown().preview).toBeNull();
    expect(tuning.tuneChannel).toHaveBeenCalledExactlyOnceWith(7, 100_300_000);
    expect(tuning.tuneCenter).not.toHaveBeenCalled();
  });

  it("selects a held channel without dragging it", async () => {
    const tuning = scopeTuning({ heldChannel: () => true });
    const { surface, shown } = await plotWith({ channels: [VOICE], tuning });
    await send(surface, "pointerdown", 750);
    await send(surface, "pointermove", 800);
    expect(shown().preview).toBeNull();
    await send(surface, "pointerup", 800);
    expect(tuning.selectChannel).toHaveBeenCalledExactlyOnceWith(7);
    expect(tuning.tuneChannel).not.toHaveBeenCalled();
  });

  it("follows the pointer over the plot and lets go over its chrome", async () => {
    const { surface, chrome, hoverRef, shown } = await plotWith();
    await send(surface, "pointermove", 250);
    expect(shown().hovering).toBe(true);
    expect(hoverRef.current).toBe(0.25);
    await send(chrome, "pointermove", 250);
    expect(shown().hovering).toBe(false);
    expect(hoverRef.current).toBeNull();
  });

  it("opens the pick menu under a finger held still, and tunes nothing as it lifts", async () => {
    const { surface, tuning, onHold } = await plotWith();
    vi.useFakeTimers();
    await send(surface, "pointerdown", 750, finger(1));
    await update(() => vi.advanceTimersByTime(HOLD_MS));
    expect(onHold).toHaveBeenCalledExactlyOnceWith(750, 10);
    await send(surface, "pointerup", 750, finger(1));
    const click = new MouseEvent("click", { bubbles: true, cancelable: true });
    surface.dispatchEvent(click);
    expect(click.defaultPrevented).toBe(true);
    expect(tuning.tuneCenter).not.toHaveBeenCalled();
  });

  it("holds nothing once the finger moved", async () => {
    const { surface, onHold } = await plotWith();
    vi.useFakeTimers();
    await send(surface, "pointerdown", 500, finger(1));
    await send(surface, "pointermove", 520, finger(1));
    await update(() => vi.advanceTimersByTime(HOLD_MS));
    expect(onHold).not.toHaveBeenCalled();
  });

  it("zooms about two fingers and tunes nothing as they lift", async () => {
    const { surface, tuning, setView, onHold } = await plotWith();
    vi.useFakeTimers();
    await send(surface, "pointerdown", 400, finger(1));
    await send(surface, "pointerdown", 600, finger(2));
    await send(surface, "pointermove", 800, finger(2));
    expect(setView).toHaveBeenLastCalledWith(
      pinchView(FULL_VIEW, { a: 0.4, b: 0.6 }, { a: 0.4, b: 0.8 }),
    );
    await send(surface, "pointerup", 800, finger(2));
    await send(surface, "pointerup", 400, finger(1));
    await update(() => vi.advanceTimersByTime(HOLD_MS));
    expect(tuning.tuneCenter).not.toHaveBeenCalled();
    expect(onHold).not.toHaveBeenCalled();
  });
});

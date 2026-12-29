import { useRef } from "react";
import { describe, expect, it, vi } from "vitest";
import { FULL_VIEW, panView, pinchView, type SpectrumView } from "../../components/spectrumView";
import { render, update } from "../../test/dom";
import { useAtlasGesture } from "./atlasGesture";

const WIDTH_PX = 1000;
const LEAST = 1e-4;
const ZOOMED: SpectrumView = { start: 0.25, end: 0.75 };

function Plot({ view, setView }: { view: SpectrumView; setView: (next: unknown) => void }) {
  const plotRef = useRef<HTMLDivElement | null>(null);
  const gesture = useAtlasGesture({ plotRef, view, setView, least: LEAST });
  return (
    <div
      ref={plotRef}
      data-plot
      data-panning={gesture.panning}
      onPointerDown={gesture.onPointerDown}
      onPointerMove={gesture.onPointerMove}
      onPointerUp={gesture.onPointerUp}
      onPointerCancel={gesture.onPointerUp}
      onDoubleClick={gesture.onDoubleClick}
    >
      <svg />
      <button type="button" data-plot-chrome>
        reset
      </button>
    </div>
  );
}

function part(container: Element, selector: string): HTMLElement {
  const found = container.querySelector<HTMLElement>(selector);
  if (found === null) {
    throw new Error(`the plot has no ${selector}`);
  }
  return found;
}

async function plotWith(view: SpectrumView = ZOOMED) {
  const setView = vi.fn();
  const { container } = await render(<Plot view={view} setView={setView} />);
  const plot = part(container, "[data-plot]");
  plot.getBoundingClientRect = () => new DOMRect(0, 0, WIDTH_PX, 200);
  const capture = vi.fn();
  plot.setPointerCapture = capture;
  plot.releasePointerCapture = vi.fn();
  plot.hasPointerCapture = () => false;
  return { plot, surface: part(plot, "svg"), chrome: part(plot, "button"), setView, capture };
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

describe("useAtlasGesture", () => {
  it("pans with a drag by the distance the pointer went", async () => {
    const { plot, surface, setView } = await plotWith();
    await send(surface, "pointerdown", 500);
    await send(surface, "pointermove", 400);
    expect(setView).toHaveBeenLastCalledWith(panView(ZOOMED, 0.1));
    expect(plot.dataset.panning).toBe("true");
    await send(surface, "pointerup", 400);
    expect(plot.dataset.panning).toBe("false");
  });

  it("leaves a click to what was clicked", async () => {
    const { surface, setView, capture } = await plotWith();
    await send(surface, "pointerdown", 500);
    await send(surface, "pointermove", 502);
    await send(surface, "pointerup", 502);
    expect(setView).not.toHaveBeenCalled();
    expect(capture).not.toHaveBeenCalled();
  });

  it("leaves a press on the map's chrome alone", async () => {
    const { chrome, setView } = await plotWith();
    await send(chrome, "pointerdown", 500);
    await send(chrome, "pointermove", 300);
    expect(setView).not.toHaveBeenCalled();
  });

  it("zooms as two fingers spread, down to a channel", async () => {
    const { surface, setView } = await plotWith(FULL_VIEW);
    await send(surface, "pointerdown", 400, finger(1));
    await send(surface, "pointerdown", 600, finger(2));
    await send(surface, "pointermove", 200, finger(1));
    expect(setView).toHaveBeenLastCalledWith(
      pinchView(FULL_VIEW, { a: 0.4, b: 0.6 }, { a: 0.2, b: 0.6 }, LEAST),
    );
  });

  it("shows the whole band on a double click", async () => {
    const { surface, chrome, setView } = await plotWith();
    await update(() => chrome.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })));
    expect(setView).not.toHaveBeenCalled();
    await update(() => surface.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })));
    expect(setView).toHaveBeenCalledExactlyOnceWith(FULL_VIEW);
  });
});

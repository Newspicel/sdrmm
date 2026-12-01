import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FULL_VIEW } from "../../components/spectrumView";
import type { WaterfallStatus, WaterfallView } from "../../gl/waterfall";
import { SPECTRUM_MAX_BINS, spectrumHub } from "../../lib/spectrum";
import type { DeviceSet } from "../../lib/types";
import { renderHook, update } from "../../test/dom";
import { type SpectrumSocket, spectrumSocket, TUNED } from "../../test/spectrumSocket";
import type { ScopeDisplay, ScopeLive } from "./scopeDisplay";
import { SCOPE_PORT, useScopeFeed } from "./scopeFeed";
import { DensityLayer } from "./scopePlot";

type Attach = (canvas: HTMLCanvasElement, onStatus?: WaterfallStatus) => WaterfallView;

const attachWaterfall = vi.hoisted(() => vi.fn<Attach>());
vi.mock(import("../../gl/waterfall"), async (original) => ({
  ...(await original()),
  attachWaterfall,
}));

interface Scene {
  set: DeviceSet | null;
  active: boolean;
  display: ScopeDisplay;
}

const STREAM = 9;
const RELEASE_MS = 60_000;
const SET = {
  id: 1,
  capabilities: { clean_fraction: 0.8 },
  settings: { sample_rate: 2_000_000 },
} as DeviceSet;

function fakeRenderer() {
  return {
    pushRow: vi.fn<WaterfallView["pushRow"]>(),
    seed: vi.fn<WaterfallView["seed"]>(),
    shiftRows: vi.fn<WaterfallView["shiftRows"]>(),
    setWindow: vi.fn<WaterfallView["setWindow"]>(),
    setColormap: vi.fn<WaterfallView["setColormap"]>(),
    dispose: vi.fn<WaterfallView["dispose"]>(),
  };
}

/** The frame clock and the observers a plot leans on, driven by hand. */
function fakeSurfaces() {
  const frames = new Map<number, FrameRequestCallback>();
  const resizes = new Map<Element, ResizeObserverCallback[]>();
  const sightings = new Map<Element, IntersectionObserverCallback>();
  let next = 0;
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    frames.set(++next, callback);
    return next;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => frames.delete(id));
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(private readonly callback: ResizeObserverCallback) {}
      observe(element: Element) {
        resizes.set(element, [...(resizes.get(element) ?? []), this.callback]);
      }
      disconnect() {}
    },
  );
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      constructor(private readonly callback: IntersectionObserverCallback) {}
      observe(element: Element) {
        sightings.set(element, this.callback);
      }
      disconnect() {}
    },
  );
  return {
    pending: () => frames.size,
    frame() {
      const due = [...frames.values()];
      frames.clear();
      for (const callback of due) {
        callback(0);
      }
    },
    resized(element: Element) {
      for (const callback of resizes.get(element) ?? []) {
        callback([], {} as ResizeObserver);
      }
    },
    onScreen(element: Element) {
      sightings.get(element)?.(
        [{ isIntersecting: true } as IntersectionObserverEntry],
        {} as IntersectionObserver,
      );
    },
  };
}

function sized(canvas: HTMLCanvasElement, box: { top: number; height: number; width: number }) {
  Object.defineProperties(canvas, {
    offsetTop: { value: box.top, configurable: true },
    clientHeight: { value: box.height, configurable: true },
    clientWidth: { value: box.width, configurable: true },
  });
}

let socket: SpectrumSocket;
let surfaces: ReturnType<typeof fakeSurfaces>;
let made = 0;
const canvases: HTMLCanvasElement[] = [];
const holds: (() => void)[] = [];

function plotCanvas(): HTMLCanvasElement {
  const element = document.body.appendChild(document.createElement("canvas"));
  canvases.push(element);
  return element;
}

function freshNode(): string {
  return `scope${++made}`;
}

/** Has the hub hear `rows` spectra of `node` before any face shows them. */
function heard(node: string, rows: number): void {
  holds.push(spectrumHub.subscribe(node, SCOPE_PORT, () => {}));
  socket.started(STREAM, node, SCOPE_PORT);
  for (let row = 0; row < rows; row++) {
    socket.push(STREAM);
  }
}

async function scope(over: Partial<Scene> = {}, node = freshNode()) {
  const renderer = fakeRenderer();
  const held: { status: WaterfallStatus } = { status: () => {} };
  if (attachWaterfall.getMockImplementation() === undefined) {
    attachWaterfall.mockImplementation((_canvas, onStatus) => {
      held.status = onStatus ?? held.status;
      return renderer;
    });
  }
  const live: { current: ScopeLive } = {
    current: { view: FULL_VIEW, modes: [], range: null, average: 1 },
  };
  const shown = (display: Partial<ScopeDisplay> = {}): ScopeDisplay =>
    ({
      live,
      view: FULL_VIEW,
      colormap: "classic",
      overlap: "auto",
      phosphor: false,
      ...display,
    }) as ScopeDisplay;
  const refs = {
    traceRef: { current: plotCanvas() },
    waterfallRef: { current: plotCanvas() },
    hoverRef: { current: null as number | null },
    densityRef: { current: null as DensityLayer | null },
  };
  const scene: Scene = { set: SET, active: true, display: shown(), ...over };
  const hook = await renderHook(
    (now: Scene) => useScopeFeed({ node, source: null, ...refs, ...now }),
    scene,
  );
  socket.started(STREAM, node, SCOPE_PORT);
  return {
    node,
    hook,
    renderer,
    scene,
    shown,
    ...refs,
    status: (error: string | null) => update(() => held.status(error)),
    push: (tuning: Parameters<SpectrumSocket["push"]>[1] = {}) =>
      update(() => socket.push(STREAM, tuning)),
  };
}

beforeEach(() => {
  attachWaterfall.mockReset();
  surfaces = fakeSurfaces();
  socket = spectrumSocket();
});

afterEach(() => {
  for (const release of holds.splice(0)) {
    release();
  }
  socket.detach();
  for (const element of canvases.splice(0)) {
    element.remove();
  }
});

describe("useScopeFeed", () => {
  it("attaches one renderer to the waterfall canvas and disposes it with the face", async () => {
    const { hook, renderer, waterfallRef, scene } = await scope();
    await hook.rerender({ ...scene, active: false });
    expect(attachWaterfall).toHaveBeenCalledTimes(1);
    expect(attachWaterfall.mock.calls[0]?.[0]).toBe(waterfallRef.current);
    expect(renderer.dispose).not.toHaveBeenCalled();

    await hook.unmount();
    expect(renderer.dispose).toHaveBeenCalledTimes(1);
  });

  it("hands each spectrum to the renderer as a row and says where it is tuned", async () => {
    const { hook, renderer, push } = await scope();
    expect(hook.current.meta).toBeNull();

    await push();
    expect(Array.from(renderer.pushRow.mock.lastCall?.[0] ?? [])).toEqual([...TUNED.bins]);
    expect(hook.current.meta).toEqual({
      centerHz: TUNED.centerHz,
      spanHz: TUNED.spanHz,
      dbMin: -110,
      dbMax: -20,
      floorDb: -100,
    });

    await push({ bins: [4, 3, 2, 1] });
    expect(Array.from(renderer.pushRow.mock.lastCall?.[0] ?? [])).toEqual([4, 3, 2, 1]);
    expect(renderer.pushRow).toHaveBeenCalledTimes(2);
    expect(renderer.seed).not.toHaveBeenCalled();
  });

  it("asks the hub for the widest spectrum at the overlap the display picked", async () => {
    const { node, hook, scene, shown } = await scope();
    const wanted = { bins: SPECTRUM_MAX_BINS, fps: 30, spectrum: true };
    expect(socket.asked(node, SCOPE_PORT)).toEqual([{ ...wanted, overlap: "auto" }]);

    await hook.rerender({ ...scene, display: shown({ overlap: "full" }) });
    expect(socket.asked(node, SCOPE_PORT).at(-1)).toEqual({ ...wanted, overlap: "full" });
  });

  it("opens on what the hub already heard", async () => {
    const node = freshNode();
    heard(node, 3);
    const { hook, renderer } = await scope({}, node);
    expect(hook.current.meta?.centerHz).toBe(TUNED.centerHz);
    expect(renderer.seed).toHaveBeenCalledTimes(1);
    const [rows, count, bins, levels] = renderer.seed.mock.calls[0] ?? [];
    expect([rows?.length, count, bins, levels?.length]).toEqual([12, 3, 4, 3]);
  });

  it("reseeds once on the next frame, however often it is asked", async () => {
    const node = freshNode();
    heard(node, 2);
    const { hook, renderer } = await scope({}, node);
    renderer.seed.mockClear();

    hook.current.scheduleReseed();
    hook.current.scheduleReseed();
    expect(renderer.seed).not.toHaveBeenCalled();
    surfaces.frame();
    expect(renderer.seed).toHaveBeenCalledTimes(1);

    hook.current.scheduleReseed();
    surfaces.frame();
    expect(renderer.seed).toHaveBeenCalledTimes(2);
  });

  it("drops a reseed still waiting when the face goes", async () => {
    const node = freshNode();
    heard(node, 2);
    const { hook, renderer } = await scope({}, node);
    renderer.seed.mockClear();

    hook.current.scheduleReseed();
    await hook.unmount();
    expect(surfaces.pending()).toBe(0);
    surfaces.frame();
    expect(renderer.seed).not.toHaveBeenCalled();
  });

  it("slides the rows on a retune and redraws them from history on a new span", async () => {
    const { hook, renderer, push } = await scope();
    await push();
    await push({ centerHz: TUNED.centerHz + TUNED.spanHz / 4 });
    expect(renderer.shiftRows).toHaveBeenCalledExactlyOnceWith(0.25);
    expect(renderer.pushRow).toHaveBeenCalledTimes(2);
    expect(hook.current.meta?.centerHz).toBe(TUNED.centerHz + TUNED.spanHz / 4);

    await push({ spanHz: TUNED.spanHz / 2 });
    expect(renderer.seed).toHaveBeenCalledTimes(1);
    expect(renderer.seed.mock.calls[0]?.[1]).toBe(3);
    expect(renderer.pushRow).toHaveBeenCalledTimes(2);
    expect(hook.current.meta?.spanHz).toBe(TUNED.spanHz / 2);
  });

  it("gives the renderer the colormap and the zoom window", async () => {
    const { hook, renderer, scene, shown } = await scope();
    expect(renderer.setColormap).toHaveBeenLastCalledWith("classic");
    expect(renderer.setWindow).toHaveBeenLastCalledWith(0, 1);

    await hook.rerender({
      ...scene,
      display: shown({ colormap: "magma", view: { start: 0.25, end: 0.75 } }),
    });
    expect(renderer.setColormap).toHaveBeenLastCalledWith("magma");
    expect(renderer.setWindow).toHaveBeenLastCalledWith(0.25, 0.5);
  });

  it("names the context a system refused and keeps the rest of the face", async () => {
    attachWaterfall.mockImplementation(() => {
      throw new Error("no WebGL2 context");
    });
    const { hook, push } = await scope();
    expect(hook.current.glError).toBe("no WebGL2 context");

    await push();
    expect(hook.current.meta?.centerHz).toBe(TUNED.centerHz);
  });

  it("follows a context that is lost and comes back", async () => {
    const { hook, status } = await scope();
    expect(hook.current.glError).toBeNull();
    await status("graphics context lost, waiting for it back");
    expect(hook.current.glError).toBe("graphics context lost, waiting for it back");
    await status(null);
    expect(hook.current.glError).toBeNull();
  });

  it("measures the waterfall again whenever it is resized", async () => {
    const { hook, waterfallRef } = await scope();
    expect(hook.current.waterfall).toEqual({ top: 0, height: 0, width: 0 });

    sized(waterfallRef.current, { top: 96, height: 204, width: 480 });
    await update(() => surfaces.resized(waterfallRef.current));
    expect(hook.current.waterfall).toEqual({ top: 96, height: 204, width: 480 });
  });

  it("asks for one paint per spectrum once the trace is on screen", async () => {
    const { traceRef, push } = await scope();
    await push();
    expect(surfaces.pending()).toBe(0);

    surfaces.onScreen(traceRef.current);
    expect(surfaces.pending()).toBe(1);
    surfaces.frame();
    expect(surfaces.pending()).toBe(0);

    await push();
    await push();
    expect(surfaces.pending()).toBe(1);
  });

  it("stops listening and painting when the face goes", async () => {
    const { node, hook, renderer, traceRef, push } = await scope();
    surfaces.onScreen(traceRef.current);
    surfaces.frame();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    await hook.unmount();
    vi.advanceTimersByTime(RELEASE_MS);
    vi.useRealTimers();
    expect(socket.released(node, SCOPE_PORT)).toBe(1);

    await push();
    expect(renderer.pushRow).not.toHaveBeenCalled();
    expect(surfaces.pending()).toBe(0);
  });

  it("hears nothing while no radio runs", async () => {
    const { node, hook, renderer, push } = await scope({ set: null });
    await push();
    expect(socket.asked(node, SCOPE_PORT)).toEqual([]);
    expect(renderer.pushRow).not.toHaveBeenCalled();
    expect(hook.current.meta).toBeNull();

    hook.current.scheduleReseed();
    expect(surfaces.pending()).toBe(0);
  });

  it("keeps a density layer only while phosphor is on", async () => {
    const { hook, scene, shown, densityRef } = await scope();
    expect(densityRef.current).toBeNull();

    await hook.rerender({ ...scene, display: shown({ phosphor: true }) });
    expect(densityRef.current).toBeInstanceOf(DensityLayer);

    await hook.rerender({ ...scene, display: shown({ phosphor: false }) });
    expect(densityRef.current).toBeNull();
  });

  it("forgets the cursor of a face that is no longer in use", async () => {
    const { hook, scene, hoverRef } = await scope();
    hoverRef.current = 0.4;
    await hook.rerender(scene);
    expect(hoverRef.current).toBe(0.4);

    await hook.rerender({ ...scene, active: false });
    expect(hoverRef.current).toBeNull();
  });
});

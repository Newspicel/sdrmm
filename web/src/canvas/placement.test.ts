import { beforeEach, describe, expect, it, vi } from "vitest";
import { setTextSize, TEXT_SIZE } from "../lib/prefs";
import type { PatchGraph, PatchNode } from "../lib/types";
import { naturalSize, nodeSize } from "./graph";
import {
  dropPosition,
  dropSize,
  PanelSlide,
  type PlacementRect,
  sameView,
  uncovered,
  useNodePlacement,
} from "./placement";

const flow = vi.hoisted(() => ({
  fitBounds: vi.fn(),
  getNodes: vi.fn(() => []),
  getViewport: vi.fn(() => ({ x: 0, y: 0, zoom: 1 })),
}));
const store = vi.hoisted(() => ({
  getState: vi.fn(() => ({ width: 1_200, height: 800 })),
}));

vi.mock("@xyflow/react", () => ({
  useReactFlow: () => flow,
  useReactFlowStoreApi: () => ({ viewportStore: store }),
}));
vi.mock("react", () => ({ useCallback: (callback: unknown) => callback }));

const viewport = { x: 1_800, y: -600, w: 1_200, h: 800 };
const size = { w: 300, h: 200 };

function overlaps(position: { x: number; y: number }, occupied: PlacementRect): boolean {
  return (
    position.x < occupied.x + occupied.w &&
    position.x + size.w > occupied.x &&
    position.y < occupied.y + occupied.h &&
    position.y + size.h > occupied.y
  );
}

function node(id: string, body: Partial<PatchNode> & Pick<PatchNode, "kind">): PatchNode {
  return { id, position: { x: 0, y: 0 }, ...body } as PatchNode;
}

beforeEach(() => {
  flow.fitBounds.mockClear();
  flow.getNodes.mockClear();
  flow.getViewport.mockClear();
  store.getState.mockClear();
});

describe("useNodePlacement", () => {
  it("fits the viewport and a new node when the visible graph is crowded", () => {
    const graph: PatchGraph = {
      nodes: [node("crowded", { kind: "scope", size: { w: 1_200, h: 800 } })],
      edges: [],
    };
    const position = useNodePlacement()(graph, "channel");

    expect(flow.fitBounds).toHaveBeenCalledTimes(1);
    const [bounds, options] = flow.fitBounds.mock.calls[0] ?? [];
    expect(options).toEqual({ padding: 0 });
    expect(bounds.x).toBeLessThanOrEqual(0);
    expect(bounds.y).toBeLessThanOrEqual(0);
    expect(bounds.x + bounds.width).toBeGreaterThanOrEqual(1_200);
    expect(bounds.y + bounds.height).toBeGreaterThanOrEqual(800);
    expect(bounds.x).toBeLessThanOrEqual(position.x);
    expect(bounds.y).toBeLessThanOrEqual(position.y);
    const dropped = dropSize("channel");
    expect(bounds.x + bounds.width).toBeGreaterThanOrEqual(position.x + dropped.w);
    expect(bounds.y + bounds.height).toBeGreaterThanOrEqual(position.y + dropped.h);
  });
});

describe("dropSize", () => {
  it("grows with the font size, as the face does", () => {
    const natural = dropSize("channel");
    setTextSize(150);
    expect(dropSize("channel")).toEqual({ w: natural.w * 1.5, h: natural.h * 1.5 });
    expect(natural.w).toBe(nodeSize("channel").w);
    setTextSize(TEXT_SIZE.base);
  });

  it("grows a face the operator can resize, as it draws", () => {
    setTextSize(150);
    expect(dropSize("scope")).toEqual(naturalSize("scope", 1.5));
    expect(dropSize("scope").w).toBeGreaterThan(nodeSize("scope").w);
    setTextSize(TEXT_SIZE.base);
  });
});

describe("dropPosition", () => {
  it("centres the first node in the visible flow coordinates", () => {
    expect(dropPosition(viewport, size, [], 20)).toEqual({ x: 2_250, y: -300 });
  });

  it("chooses the nearest clear visible position deterministically", () => {
    const occupied = [
      { x: 2_200, y: -350, w: 400, h: 300 },
      { x: 1_820, y: -580, w: 300, h: 200 },
    ];
    const first = dropPosition(viewport, size, occupied, 20);
    const second = dropPosition(viewport, size, occupied, 20);

    expect(second).toEqual(first);
    expect(first.x).toBeGreaterThanOrEqual(viewport.x);
    expect(first.y).toBeGreaterThanOrEqual(viewport.y);
    expect(first.x + size.w).toBeLessThanOrEqual(viewport.x + viewport.w);
    expect(first.y + size.h).toBeLessThanOrEqual(viewport.y + viewport.h);
    expect(occupied.every((rect) => !overlaps(first, rect))).toBe(true);
  });

  it("uses an edge of an existing node to find a narrow clear lane", () => {
    const occupied = [
      { x: 1_800, y: -600, w: 1_200, h: 250 },
      { x: 1_800, y: -100, w: 1_200, h: 300 },
    ];
    const position = dropPosition(viewport, size, occupied, 20);

    expect(position.y).toBe(-320);
    expect(occupied.every((rect) => !overlaps(position, rect))).toBe(true);
  });

  it("places a node clear of the others when the visible area is full", () => {
    const occupied = [{ x: viewport.x, y: viewport.y, w: viewport.w, h: viewport.h }];
    const first = dropPosition(viewport, size, occupied, 20);
    const second = dropPosition(viewport, size, occupied, 20);

    expect(second).toEqual(first);
    expect(occupied.every((rect) => !overlaps(first, rect))).toBe(true);
  });

  it("finds a clear position for the fixed-size starter patch", () => {
    const starterViewport = { x: -170, y: -52, w: 1_280, h: 684 };
    const channel = { w: 440, h: 300 };
    const occupied = [
      { x: 0, y: 0, w: 380, h: 420 },
      { x: 420, y: 0, w: 520, h: 360 },
      { x: 420, y: 380, w: 320, h: 200 },
    ];
    const position = dropPosition(starterViewport, channel, occupied, 24);

    expect(
      occupied.every(
        (rect) =>
          position.x + channel.w <= rect.x ||
          position.x >= rect.x + rect.w ||
          position.y + channel.h <= rect.y ||
          position.y >= rect.y + rect.h,
      ),
    ).toBe(true);
  });

  it("stays beside the view rather than across the patch when it has to widen", () => {
    const occupied = [
      { x: viewport.x, y: viewport.y, w: viewport.w, h: viewport.h },
      { x: 20_000, y: 20_000, w: 400, h: 400 },
    ];
    const position = dropPosition(viewport, size, occupied, 20);

    expect(position.x).toBeLessThan(viewport.x + viewport.w + size.w);
    expect(position.y).toBeLessThan(viewport.y + viewport.h + size.h);
    expect(occupied.every((rect) => !overlaps(position, rect))).toBe(true);
  });
});

describe("uncovered", () => {
  const view = { x: 100, y: 50, zoom: 1 };
  const face = { x: 600, y: 200, w: 480, h: 312 };
  const MIN_ZOOM = 0.15;

  it("leaves the canvas alone while the pane still shows the whole face", () => {
    expect(uncovered(view, face, 1280, MIN_ZOOM)).toBe(view);
    expect(uncovered(view, face, 1204, MIN_ZOOM)).toBe(view);
  });

  it("slides a covered face left until it clears the edge by the screen gap", () => {
    const slid = uncovered(view, face, 896, MIN_ZOOM);
    expect(slid).toEqual({ x: -208, y: 50, zoom: 1 });
    expect(face.x + slid.x + face.w).toBe(896 - 24);
  });

  it("measures the face at the zoom it is drawn at", () => {
    const small = { ...face, x: 100, w: 300 };
    const slid = uncovered({ x: 100, y: 50, zoom: 2 }, small, 896, MIN_ZOOM);
    expect(slid).toEqual({ x: 72, y: 50, zoom: 2 });
    expect((small.x + small.w) * 2 + slid.x).toBe(896 - 24);
  });

  it("zooms out about the face's corner when the pane is narrower than the face", () => {
    const wide = { ...face, w: 1060 };
    const fitted = uncovered(view, wide, 896, MIN_ZOOM);
    expect(fitted.zoom).toBeCloseTo(0.8);
    expect(wide.x * fitted.zoom + fitted.x).toBeCloseTo(24);
    expect((wide.x + wide.w) * fitted.zoom + fitted.x).toBeCloseTo(896 - 24);
    expect(wide.y * fitted.zoom + fitted.y).toBeCloseTo(wide.y + view.y);
  });

  it("never zooms out past the canvas limit", () => {
    expect(uncovered(view, { ...face, w: 100_000 }, 896, MIN_ZOOM).zoom).toBe(MIN_ZOOM);
  });
});

describe("sameView", () => {
  it("tells a canvas that was moved from one that only rounded", () => {
    const at = { x: -208, y: 50, zoom: 0.8 };
    expect(sameView(at, { x: -208.2, y: 50.1, zoom: 0.8 })).toBe(true);
    expect(sameView(at, { ...at, x: -207 })).toBe(false);
    expect(sameView(at, { ...at, zoom: 0.81 })).toBe(false);
  });
});

describe("PanelSlide", () => {
  const home = { x: 100, y: 50, zoom: 1 };
  const far = { x: 600, y: 200, w: 480, h: 312 };
  const near = { x: 0, y: 200, w: 480, h: 312 };
  const MIN_ZOOM = 0.15;

  it("calls the view the operator's own until it slides", () => {
    const slide = new PanelSlide();
    expect(slide.own(home)).toBe(home);
    expect(slide.settle(home, near, 896, MIN_ZOOM)).toBe(home);
    expect(slide.own(home)).toBe(home);
  });

  it("remembers the view it slid from, not where the slide put it", () => {
    const slide = new PanelSlide();
    const at = slide.settle(home, far, 896, MIN_ZOOM);
    expect(at).toEqual({ x: -208, y: 50, zoom: 1 });
    expect(slide.own(at)).toBe(home);
    expect(slide.own({ ...at })).toBe(home);
  });

  it("goes back when the panel lets go, or moves on to a face it does not cover", () => {
    const slide = new PanelSlide();
    const at = slide.settle(home, far, 896, MIN_ZOOM);
    expect(slide.settle(at, near, 896, MIN_ZOOM)).toBe(home);
    expect(slide.own(at)).toBe(at);

    const again = slide.settle(home, far, 896, MIN_ZOOM);
    expect(slide.settle(again, null, 1280, MIN_ZOOM)).toBe(home);
    expect(slide.own(home)).toBe(home);
  });

  it("slides again from the same view when only the pane width changes", () => {
    const slide = new PanelSlide();
    const at = slide.settle(home, far, 896, MIN_ZOOM);
    const narrower = slide.settle(at, far, 800, MIN_ZOOM);
    expect(narrower.x).toBe(at.x - 96);
    expect(slide.own(narrower)).toBe(home);
  });

  it("takes a view the operator moved as their own", () => {
    const slide = new PanelSlide();
    const at = slide.settle(home, far, 896, MIN_ZOOM);
    const moved = { ...at, x: at.x + 40 };
    expect(slide.own(moved)).toBe(moved);
    expect(slide.settle(moved, null, 1280, MIN_ZOOM)).toBe(moved);
  });
});

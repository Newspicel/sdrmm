import { afterEach, describe, expect, it, vi } from "vitest";
import { attachWaterfall, COLORMAPS, DEFAULT_COLORMAP } from "./waterfall";

describe("COLORMAPS", () => {
  it("holds the index order the shader switches on", () => {
    expect([...COLORMAPS]).toEqual(["classic", "magma", "inferno", "plasma", "viridis", "gray"]);
  });

  it("defaults to the map an unknown name also falls back to", () => {
    expect(COLORMAPS.indexOf(DEFAULT_COLORMAP)).toBe(0);
  });
});

describe("attachWaterfall", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("draws without a graphics context where the system grants none", () => {
    vi.stubGlobal("window", {
      clearTimeout: vi.fn(),
      setTimeout: vi.fn(),
      addEventListener: vi.fn(),
      matchMedia: () => ({ addEventListener: vi.fn(), removeEventListener: vi.fn() }),
    });
    vi.stubGlobal(
      "requestAnimationFrame",
      vi.fn(() => 1),
    );
    vi.stubGlobal("cancelAnimationFrame", vi.fn());
    const asked = vi.fn(() => null);
    vi.stubGlobal("document", { createElement: () => ({ getContext: asked }) });
    const observer = { observe: vi.fn(), disconnect: vi.fn(), unobserve: vi.fn() };
    vi.stubGlobal(
      "IntersectionObserver",
      vi.fn(function IntersectionObserver() {
        return observer;
      }),
    );
    vi.stubGlobal(
      "ResizeObserver",
      vi.fn(function ResizeObserver() {
        return observer;
      }),
    );
    const said = vi.fn();
    const canvas = { getContext: () => null } as unknown as HTMLCanvasElement;

    const plot = attachWaterfall(canvas, said);
    plot.pushRow(new Uint8Array(16));

    expect(asked).toHaveBeenCalledWith(
      "webgl2",
      expect.objectContaining({ failIfMajorPerformanceCaveat: true }),
    );
    expect(said.mock.calls).toEqual([[null]]);
    attachWaterfall(canvas, said);
    expect(asked).toHaveBeenCalledOnce();
  });
});

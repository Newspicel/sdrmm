import type { Map as MapLibreMap } from "maplibre-gl";
import { describe, expect, it, vi } from "vitest";
import { frameTargetsOnce } from "./sources";

describe("frameTargetsOnce", () => {
  it("frames targets either side of the date line as one small area", () => {
    const fitBounds = vi.fn();
    const map = { fitBounds } as unknown as Pick<MapLibreMap, "fitBounds">;
    const targets = {
      features: [
        { geometry: { coordinates: [179, 10] as [number, number] } },
        { geometry: { coordinates: [-179, 11] as [number, number] } },
      ],
    };

    frameTargetsOnce(map, targets, { current: false });

    expect(fitBounds).toHaveBeenCalledWith(
      [
        [179, 10],
        [181, 11],
      ],
      { padding: 56, maxZoom: 9, duration: 0 },
    );
  });
});

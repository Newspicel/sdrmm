import { describe, expect, it } from "vitest";
import { catalogBody, processorBody } from "../test/catalog";
import { placed } from "../test/fixtures";
import { copiesFace } from "./InspectorPanel";

describe("copiesFace", () => {
  it("leaves a processor's sized display face on the canvas", () => {
    for (const type of ["passive_radar", "correlator", "spatial_spectrum"]) {
      expect(copiesFace(placed(type, processorBody(type)))).toBe(false);
    }
  });

  it("copies a face that fits its controls", () => {
    expect(copiesFace(placed("pol", processorBody("polarimeter")))).toBe(true);
    expect(copiesFace(placed("arr", catalogBody("array")))).toBe(true);
    expect(copiesFace(placed("scope", { kind: "scope" }))).toBe(false);
  });
});

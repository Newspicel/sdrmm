import { describe, expect, it } from "vitest";
import { sweepsAgain } from "./useSweeper";

const REQUEST = {
  port: "COM3",
  start_hz: 1_000_000,
  stop_hz: 30_000_000,
  points: 101,
  averages: 1,
};

describe("live sweep loop", () => {
  it("sweeps again once the last sweep is back", () => {
    expect(sweepsAgain(true, false, true, REQUEST)).toBe(true);
    expect(sweepsAgain(true, true, true, REQUEST)).toBe(false);
  });

  it("stays still when live is off or no instrument is picked", () => {
    expect(sweepsAgain(false, false, true, REQUEST)).toBe(false);
    expect(sweepsAgain(true, false, true, null)).toBe(false);
  });

  it("pauses while the measure view is hidden", () => {
    expect(sweepsAgain(true, false, false, REQUEST)).toBe(false);
  });
});

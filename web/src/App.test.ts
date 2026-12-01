import { describe, expect, it } from "vitest";
import { loadFault } from "./App";

const FAILED = { error: new Error("catalog: 500"), data: undefined };
const LOADED = { error: null, data: {} };

describe("loadFault", () => {
  it("names the first startup query that never loaded", () => {
    expect(loadFault(LOADED, FAILED)).toBe("catalog: 500");
  });

  it("ignores a failed refetch that still holds data", () => {
    expect(loadFault(LOADED, { error: new Error("stale"), data: {} })).toBeNull();
  });

  it("finds nothing while every query loaded", () => {
    expect(loadFault(LOADED, LOADED)).toBeNull();
  });
});

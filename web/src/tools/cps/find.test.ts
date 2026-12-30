import { describe, expect, it } from "vitest";
import { found, nextEntry } from "./find";

const NAMES = ["Ulm TS1", "Ulm FM", "Berlin TS1"];

describe("finding entries", () => {
  it("wants every word, in any order and case", () => {
    expect(found(NAMES, "ts1 ULM", String)).toEqual([0]);
    expect(found(NAMES, "ts1", String)).toEqual([0, 2]);
    expect(found(NAMES, " ", String)).toEqual([0, 1, 2]);
  });

  it("walks what is shown and stops at the ends", () => {
    expect(nextEntry([0, 2], 0, "ArrowDown")).toBe(2);
    expect(nextEntry([0, 2], 2, "ArrowDown")).toBe(undefined);
    expect(nextEntry([0, 2], 2, "ArrowUp")).toBe(0);
    expect(nextEntry([0, 2], 1, "ArrowDown")).toBe(0);
    expect(nextEntry([0, 2], 0, "a")).toBe(undefined);
  });
});

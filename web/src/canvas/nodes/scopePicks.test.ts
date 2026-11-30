import { describe, expect, it } from "vitest";
import { type PicksEvent, type PicksState, scopePicksState } from "./scopePicks";

const PICK = { hz: 100_000_000, offsetHz: 0 };
const AT_A: readonly PicksEvent[] = [
  { type: "frame", frame: "a" },
  { type: "open", menu: { pick: PICK, at: { x: 0.5, y: 0.5 }, frame: "a" } },
];

function opened(): PicksState {
  return AT_A.reduce(scopePicksState, { frame: "a", menu: null, picker: null });
}

describe("scopePicksState", () => {
  it("keeps the menu closed when the view comes back", () => {
    const away = scopePicksState(opened(), { type: "frame", frame: "b" });
    const back = scopePicksState(away, { type: "frame", frame: "a" });
    expect(back.menu).toBeNull();
  });

  it("keeps the picker closed when the view comes back", () => {
    const picking = scopePicksState(opened(), { type: "pick" });
    expect(picking.picker).toEqual(PICK);
    const away = scopePicksState(picking, { type: "frame", frame: "b" });
    expect(scopePicksState(away, { type: "frame", frame: "a" }).picker).toBeNull();
  });

  it("refuses a menu picked on another frame", () => {
    const state = scopePicksState(opened(), { type: "frame", frame: "b" });
    const stale = scopePicksState(state, AT_A[1] as PicksEvent);
    expect(stale.menu).toBeNull();
  });
});

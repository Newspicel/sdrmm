import { describe, expect, it } from "vitest";
import type { Bookmark } from "../lib/types";
import { bookmarkGroups, groupHz, groupTitle, UNGROUPED } from "./bookmarks";

function bookmark(id: number, freq_hz: number, group?: string | null): Bookmark {
  return { id, freq_hz, label: `#${id}`, group };
}

describe("bookmarkGroups", () => {
  it("sorts named groups by name, the ungrouped last", () => {
    const groups = bookmarkGroups([
      bookmark(1, 1),
      bookmark(2, 2, "marine"),
      bookmark(3, 3, " airband "),
    ]);
    expect(groups.map((group) => group.name)).toEqual(["airband", "marine", ""]);
    expect(groups.map((group) => groupTitle(group.name)).at(-1)).toBe(UNGROUPED);
  });

  it("takes a missing and a blank group as ungrouped", () => {
    const groups = bookmarkGroups([bookmark(1, 1), bookmark(2, 2, null), bookmark(3, 3, "  ")]);
    expect(groups).toHaveLength(1);
    expect(groups[0]?.bookmarks).toHaveLength(3);
  });

  it("sorts each group by frequency", () => {
    const groups = bookmarkGroups([bookmark(1, 300, "a"), bookmark(2, 100, "a")]);
    expect(groups[0]?.bookmarks.map((entry) => entry.freq_hz)).toEqual([100, 300]);
  });
});

describe("groupHz", () => {
  it("rounds, lists each once and drops 0 Hz", () => {
    const bookmarks = [bookmark(1, 200.4), bookmark(2, 199.8), bookmark(3, 0), bookmark(4, 100)];
    expect(groupHz({ name: "a", bookmarks })).toEqual([100, 200]);
  });
});

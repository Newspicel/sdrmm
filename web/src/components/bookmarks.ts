import type { Bookmark } from "../lib/types";
import { mergeHz } from "./scanner";

export const UNGROUPED = "Ungrouped";

export interface BookmarkGroup {
  /** Empty for the bookmarks without a group. */
  name: string;
  bookmarks: Bookmark[];
}

export function groupName(text: string | null | undefined): string | null {
  const name = text?.trim() ?? "";
  return name === "" ? null : name;
}

export function groupTitle(name: string): string {
  return name === "" ? UNGROUPED : name;
}

function byName(a: BookmarkGroup, b: BookmarkGroup): number {
  return a.name === "" || b.name === ""
    ? Number(a.name === "") - Number(b.name === "")
    : a.name.localeCompare(b.name);
}

/** Named groups by name, the ungrouped last, each sorted by frequency. */
export function bookmarkGroups(bookmarks: readonly Bookmark[]): BookmarkGroup[] {
  const groups = new Map<string, Bookmark[]>();
  for (const bookmark of bookmarks) {
    const name = groupName(bookmark.group) ?? "";
    groups.set(name, [...(groups.get(name) ?? []), bookmark]);
  }
  return [...groups]
    .map(([name, members]) => ({
      name,
      bookmarks: members.toSorted((a, b) => a.freq_hz - b.freq_hz),
    }))
    .toSorted(byName);
}

/** The whole-Hz frequencies a scan can take from a group, each once. */
export function groupHz(group: BookmarkGroup): number[] {
  const whole = group.bookmarks.map((bookmark) => Math.round(bookmark.freq_hz));
  return mergeHz(
    [],
    whole.filter((hz) => Number.isFinite(hz) && hz > 0),
  );
}

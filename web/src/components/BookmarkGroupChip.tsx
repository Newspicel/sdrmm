import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { bookmarksQuery } from "../lib/api";
import { Button } from "./BaseControls";
import { bookmarkGroups, groupHz, groupTitle } from "./bookmarks";
import { BTN_SM } from "./controls";
import { SettingChip } from "./face/Chips";
import { Select } from "./Select";
import { mergeHz } from "./scanner";

export function BookmarkGroupChip({
  frequencies,
  onCopy,
}: {
  frequencies: readonly number[];
  onCopy: (next: number[]) => void;
}) {
  const bookmarks = useQuery(bookmarksQuery());
  const [picked, setPicked] = useState<string | null>(null);
  const groups = bookmarkGroups(bookmarks.data ?? [])
    .map((entry) => ({ name: entry.name, hz: groupHz(entry) }))
    .filter((entry) => entry.hz.length > 0);
  const group = groups.find((entry) => entry.name === picked) ?? groups[0];
  const held = new Set(frequencies);
  const copied = group === undefined || group.hz.every((hz) => held.has(hz));
  const options =
    group === undefined
      ? [{ value: "", label: "None" }]
      : groups.map(({ name, hz }) => ({
          value: name,
          label: `${groupTitle(name)} (${hz.length})`,
        }));
  return (
    <SettingChip
      label="Bookmark group"
      value={group === undefined ? "none" : groupTitle(group.name)}
      title="Copies the frequencies once"
      quiet
    >
      {() => (
        <div className="flex items-center gap-1">
          <Select
            label="Bookmark group"
            className="min-w-0 flex-1"
            value={group?.name ?? ""}
            disabled={group === undefined}
            options={options}
            onChange={setPicked}
          />
          <Button
            type="button"
            className={BTN_SM}
            aria-label="Copy bookmark group"
            disabled={copied}
            onClick={() => group !== undefined && onCopy(mergeHz(frequencies, group.hz))}
          >
            Copy
          </Button>
        </div>
      )}
    </SettingChip>
  );
}

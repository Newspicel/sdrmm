import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import { Button, Input } from "../../components/BaseControls";
import { FIELD, TABLE_CELL, TABLE_HEAD } from "../../components/controls";
import { WindowedTable } from "../../components/WindowedTable";
import { found, nextEntry } from "./find";

export interface Column<T> {
  label: string;
  cell: (entry: T) => string | number | undefined;
  strong?: boolean;
}

/** The entries a search leaves, by index, with the field that searches. */
export function useFind<T>(entries: readonly T[], label: string, text: (entry: T) => string) {
  const [search, setSearch] = useState("");
  const field = (
    <Input
      className={`${FIELD} w-56`}
      type="search"
      aria-label={label}
      placeholder={label}
      value={search}
      onChange={(event) => setSearch(event.target.value)}
    />
  );
  return { field, shown: found(entries, search, text), clear: () => setSearch("") };
}

/** Entries by name: click a row or go through them with the arrow keys. */
export function EntryTable<T extends { name: string }>({
  entries,
  shown,
  columns,
  picked,
  onPick,
}: {
  entries: readonly T[];
  shown: readonly number[];
  columns: readonly Column<T>[];
  picked: number;
  onPick: (index: number) => void;
}) {
  const scroller = useRef<HTMLDivElement | null>(null);
  const rowOf = (index: number) =>
    scroller.current?.querySelector<HTMLElement>(`[data-entry="${index}"]`);

  useEffect(() => {
    scroller.current
      ?.querySelector(`[data-entry="${picked}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [picked]);

  const walk = (event: KeyboardEvent) => {
    const next = nextEntry(shown, picked, event.key);
    if (next === undefined) {
      return;
    }
    event.preventDefault();
    onPick(next);
    requestAnimationFrame(() => rowOf(next)?.focus());
  };

  return (
    <div ref={scroller} className="min-h-0 min-w-0 flex-1 overflow-auto" onKeyDown={walk}>
      <WindowedTable
        scroller={scroller}
        keys={shown.map(String)}
        pinned={String(picked)}
        columns={columns.length + 2}
        className="w-full border-collapse"
        head={
          <thead className="sticky top-0 z-10 bg-panel-3">
            <tr>
              <th className={`${TABLE_HEAD} w-12 text-right`}>#</th>
              <th className={TABLE_HEAD}>Name</th>
              {columns.map(({ label }) => (
                <th key={label} className={`${TABLE_HEAD} whitespace-nowrap`}>
                  {label}
                </th>
              ))}
            </tr>
          </thead>
        }
        renderRow={(at) => {
          const index = shown[at] ?? 0;
          const entry = entries[index];
          return (
            entry !== undefined && (
              <EntryRow
                entry={entry}
                index={index}
                columns={columns}
                picked={index === picked}
                onPick={() => onPick(index)}
              />
            )
          );
        }}
      />
      {shown.length === 0 && entries.length > 0 && (
        <p className="px-3 py-2 text-xs text-ink-dim">Nothing matches.</p>
      )}
    </div>
  );
}

function EntryRow<T extends { name: string }>({
  entry,
  index,
  columns,
  picked,
  onPick,
}: {
  entry: T;
  index: number;
  columns: readonly Column<T>[];
  picked: boolean;
  onPick: () => void;
}) {
  return (
    <tr
      className={`cursor-pointer border-b border-line/60 ${picked ? "bg-accent/15" : "hover:bg-panel-2"}`}
      onClick={onPick}
    >
      <td className={`${TABLE_CELL} text-right text-ink-faint`}>{index + 1}</td>
      <td className={TABLE_CELL}>
        <Button
          type="button"
          data-entry={index}
          aria-current={picked}
          className="w-full scroll-mt-8 whitespace-nowrap text-left font-medium text-ink"
        >
          {entry.name}
        </Button>
      </td>
      {columns.map(({ label, cell, strong }) => (
        <td
          key={label}
          title={String(cell(entry) ?? "")}
          className={`${TABLE_CELL} max-w-80 truncate ${strong === true ? "text-ink" : "text-ink-dim"}`}
        >
          {cell(entry)}
        </td>
      ))}
    </tr>
  );
}

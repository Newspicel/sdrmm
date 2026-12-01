import { type RefObject, useState } from "react";
import { useNodeRemembered } from "../canvas/useNodeRemembered";
import { useKindLabel } from "../lib/eventKinds";
import { oneOf } from "../lib/remembered";
import type { LogGroupKey } from "../lib/types";
import { Button } from "./BaseControls";
import { TABLE_CELL, TABLE_HEAD, TABLE_TEXT, tableRow } from "./controls";
import { formatClock } from "./decoderViews";
import { RowDetail } from "./LogRowDetail";
import {
  formatAirtime,
  GROUP_SORTS,
  type GroupRow,
  type GroupSort,
  hasAirtime,
  sortGroups,
} from "./logGroups";
import { WindowedTable } from "./WindowedTable";

const IS_SORT = oneOf(GROUP_SORTS);

interface Column {
  key: string;
  label: string;
  width?: number;
  sort?: GroupSort;
  right?: boolean;
}

function columnsFor(by: LogGroupKey, airtime: boolean): Column[] {
  const columns: Column[] = [
    {
      key: "key",
      label: by === "frequency" ? "Frequency" : "Station",
      width: by === "frequency" ? 116 : 152,
      sort: "key",
      right: by === "frequency",
    },
    { key: "kind", label: "Kind", width: 96 },
    { key: "count", label: "Hits", width: 76, sort: "count", right: true },
  ];
  if (airtime) {
    columns.push({ key: "airtime", label: "Airtime", width: 72, right: true });
  }
  columns.push(
    { key: "last", label: "Last", width: 84, sort: "last" },
    { key: "latest", label: "Latest" },
  );
  return columns;
}

export function DecoderLogGroups({
  node,
  rows,
  by,
  scroller,
}: {
  node: string;
  rows: readonly GroupRow[];
  by: LogGroupKey;
  scroller: RefObject<HTMLDivElement | null>;
}) {
  const [sort, setSort] = useNodeRemembered<GroupSort>(node, "logSort", "last", IS_SORT);
  const [opened, setOpened] = useState<string | null>(null);
  const kindLabel = useKindLabel();
  const airtime = hasAirtime(rows);
  const columns = columnsFor(by, airtime);
  const sorted = sortGroups(rows, sort, by);
  const toggle = (key: string): void => setOpened((current) => (current === key ? null : key));
  return (
    <WindowedTable
      scroller={scroller}
      keys={sorted.map((row) => row.key)}
      pinned={opened}
      columns={columns.length}
      className="w-full table-fixed border-collapse text-xs"
      head={
        <>
          <colgroup>
            {columns.map((column) => (
              <col
                key={column.key}
                style={column.width === undefined ? undefined : { width: column.width }}
              />
            ))}
          </colgroup>
          <thead className="sticky top-0 bg-panel">
            <tr className="border-b border-line">
              {columns.map((column) => (
                <SortHead key={column.key} column={column} sort={sort} onSort={setSort} />
              ))}
            </tr>
          </thead>
        </>
      }
      renderRow={(index) => {
        const row = sorted[index];
        return (
          row !== undefined && (
            <GroupRows
              row={row}
              kind={kindLabel(row.kind)}
              striped={index % 2 === 1}
              byFrequency={by === "frequency"}
              airtime={airtime}
              span={columns.length}
              open={opened === row.key}
              onToggle={toggle}
            />
          )
        );
      }}
    />
  );
}

function SortHead({
  column,
  sort,
  onSort,
}: {
  column: Column;
  sort: GroupSort;
  onSort: (sort: GroupSort) => void;
}) {
  const align = column.right ? "text-right" : "";
  if (column.sort === undefined) {
    return <th className={`${TABLE_HEAD} ${align} truncate`}>{column.label}</th>;
  }
  const by = column.sort;
  const active = sort === by;
  return (
    <th
      className={`${TABLE_HEAD} ${align} p-0`}
      aria-sort={active ? (by === "key" ? "ascending" : "descending") : "none"}
    >
      <Button
        type="button"
        className={`block w-full truncate px-2 py-1 ${align} hover:text-ink focus-visible:outline focus-visible:outline-accent ${
          active ? "text-ink" : ""
        }`}
        onClick={() => onSort(by)}
      >
        {column.label}
        {active ? (by === "key" ? " ↑" : " ↓") : ""}
      </Button>
    </th>
  );
}

function GroupRows({
  row,
  kind,
  striped,
  byFrequency,
  airtime,
  span,
  open,
  onToggle,
}: {
  row: GroupRow;
  kind: string;
  striped: boolean;
  byFrequency: boolean;
  airtime: boolean;
  span: number;
  open: boolean;
  onToggle: (key: string) => void;
}) {
  return (
    <>
      <tr
        className={tableRow(striped)}
        aria-expanded={open}
        tabIndex={0}
        onClick={() => onToggle(row.key)}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            onToggle(row.key);
          }
        }}
      >
        <td
          className={`${TABLE_CELL} truncate text-ink ${byFrequency ? "text-right" : ""}`}
          title={row.label}
        >
          {row.label}
        </td>
        <td className={`${TABLE_TEXT} truncate text-ink-dim`}>{kind}</td>
        <td className={`${TABLE_CELL} truncate text-right text-ink`}>{row.count}</td>
        {airtime && (
          <td className={`${TABLE_CELL} truncate text-right text-ink-dim`}>
            {formatAirtime(row.airtimeMs)}
          </td>
        )}
        <td
          className={`${TABLE_CELL} truncate text-ink-dim`}
          title={`First ${row.firstAt}\nLast ${row.lastAt}`}
        >
          {formatClock(row.lastAt)}
        </td>
        <td className={`${TABLE_TEXT} truncate text-ink`} title={row.latest.summary}>
          {row.latest.summary}
        </td>
      </tr>
      {open && (
        <tr className="bg-panel-2">
          <td colSpan={span} className="px-3 py-2">
            <RowDetail row={row.latest} />
          </td>
        </tr>
      )}
    </>
  );
}

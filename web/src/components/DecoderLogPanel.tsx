import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type RefObject, useEffect, useMemo, useRef, useState } from "react";
import { useWorkspaceSelect } from "../canvas/context";
import { Inspect, InspectSection } from "../canvas/inspector";
import { FaceBody, FaceEmpty, FaceFooter } from "../canvas/nodes/NodeShell";
import {
  clearDecoderLog,
  DECODER_LOG_KEY,
  decoderLogGroupsQuery,
  decoderLogQuery,
} from "../lib/api";
import { useKindLabel } from "../lib/eventKinds";
import { refreshKey } from "../lib/refresh";
import { useSinkFeed } from "../lib/sinks";
import type { DecodedRecord, LogGroupKey } from "../lib/types";
import { Input } from "./BaseControls";
import { ConfirmButton } from "./ConfirmButton";
import { FIELD_SM, TABLE_CELL, TABLE_HEAD, TABLE_TEXT, tableRow } from "./controls";
import { DecoderLogGroups } from "./DecoderLogGroups";
import { DownloadMenu } from "./DownloadMenu";
import {
  buildRows,
  COLUMN_STEP,
  type ColumnWidths,
  callsignTitle,
  clearedCount,
  collectLive,
  DEFAULT_LOG_FILTER,
  droppedNotice,
  extendTail,
  FLEX_COLUMN,
  isFiltered,
  LIMIT_OPTIONS,
  LOG_COLUMNS,
  type LogFilter,
  type LogRow,
  liveTail,
  logDownloads,
  type NodeNames,
  nodeNames,
  readColumnWidths,
  resizeColumn,
  rowIds,
  stationOf,
  stripedAt,
  toQuery,
  totalColumnWidth,
  type WireScope,
  writeColumnWidths,
} from "./decoderLog";
import { formatClock } from "./decoderViews";
import { Chips, ChoiceChip } from "./face/Chips";
import { FaceFault } from "./face/Fault";
import { FaceStats, Stat } from "./face/Stats";
import { formatMhz } from "./format";
import { RowDetail } from "./LogRowDetail";
import { groupOf, groupRows, VIEW_CHOICES, viewOf } from "./logGroups";
import { WindowedTable } from "./WindowedTable";

const SEARCH_DEBOUNCE_MS = 250;

function newestMs(records: readonly { at: string }[]): number {
  const at = Date.parse(records[0]?.at ?? "");
  return Number.isNaN(at) ? 0 : at;
}

/** The feed's frames since the face opened. A feed that starts over has the stored page reread. */
function useLiveTail(feed: readonly DecodedRecord[], cap: number): readonly DecodedRecord[] {
  const queryClient = useQueryClient();
  const [tail, setTail] = useState(() => liveTail(feed));
  if (tail.feed !== feed) {
    setTail(extendTail(tail, feed, cap));
  }
  useEffect(() => {
    if (tail.gaps > 0) {
      refreshKey(queryClient, DECODER_LOG_KEY);
    }
  }, [tail.gaps, queryClient]);
  return tail.records;
}

/** Saves the widths as the state holds them, not as the last render read them. */
function persistWidths(widths: ColumnWidths): ColumnWidths {
  writeColumnWidths(widths);
  return widths;
}

const LIMIT_CHOICES = LIMIT_OPTIONS.map((n) => ({ value: n, label: String(n) }));

export function DecoderLogPanel({
  wires,
  group,
  onGroup,
  limit,
  onLimit,
}: {
  wires: WireScope;
  group: LogGroupKey | null;
  onGroup: (group: LogGroupKey | null) => void;
  limit: number;
  onLimit: (limit: number) => void;
}) {
  const queryClient = useQueryClient();
  const [q, setQ] = useState(DEFAULT_LOG_FILTER.q);
  const filter = useMemo<LogFilter>(() => ({ q, limit }), [q, limit]);
  const [search, setSearch] = useState(DEFAULT_LOG_FILTER.q);
  const [cleared, setCleared] = useState<number | null>(null);
  const [widths, setWidths] = useState<ColumnWidths>(readColumnWidths);
  const commit = (): void => setWidths(persistWidths);
  const scroller = useRef<HTMLDivElement | null>(null);
  const named = useWorkspaceSelect((workspace) => nodeNames(workspace.graph));
  const names = useMemo<NodeNames>(() => new Map(named), [named]);

  useEffect(() => {
    if (search === q) {
      return;
    }
    const timer = window.setTimeout(() => setQ(search), SEARCH_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [search, q]);

  const query = toQuery(filter, wires);
  const log = useQuery({ ...decoderLogQuery(query), enabled: group === null });
  const grouped = useQuery({
    ...decoderLogGroupsQuery(query, group ?? "frequency"),
    enabled: group !== null,
  });
  const groups = useMemo(
    () => (group === null ? [] : groupRows(grouped.data?.groups ?? [], group, names)),
    [grouped.data, group, names],
  );
  const feed = useSinkFeed(wires.sink);
  const lost = feed.lost;
  const [clearedAt, setClearedAt] = useState(0);

  const live = useLiveTail(feed.records, limit);
  const entries = log.data?.entries;
  const rows = useMemo(
    () => buildRows(entries ?? [], collectLive(live, filter, clearedAt, names), limit),
    [entries, live, filter, clearedAt, names, limit],
  );

  const clearMut = useMutation({
    mutationFn: () => clearDecoderLog(query),
    onSuccess: (deleted) => {
      setClearedAt(newestMs(feed.records));
      setCleared(clearedCount(deleted, rows, group === null));
    },
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: DECODER_LOG_KEY });
    },
  });

  const pickLimit = (next: number): void => {
    setCleared(null);
    onLimit(next);
  };

  const source = group === null ? log : grouped;
  const droppedRows = source.data?.dropped ?? 0;
  const dropped = droppedNotice(lost, droppedRows);
  const total = source.data?.total ?? 0;
  const shown = group === null ? rows.length : groups.length;

  return (
    <>
      <Inspect node={wires.sink}>
        <InspectSection>
          <Chips inset="none">
            <ChoiceChip
              label="Group"
              title="One row per frequency or station"
              value={viewOf(group)}
              options={VIEW_CHOICES}
              onChange={(view) => onGroup(groupOf(view))}
            />
            <ChoiceChip
              label="Rows"
              title="Row limit"
              value={filter.limit}
              options={LIMIT_CHOICES}
              onChange={pickLimit}
            />
          </Chips>
        </InspectSection>
      </Inspect>
      <FaceBody scroll={false}>
        <div className="flex min-h-0 flex-1 flex-col gap-2 p-2">
          <div className="flex items-center gap-2">
            <Input
              className={`${FIELD_SM} min-w-0 flex-1`}
              placeholder="Search station or summary"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              aria-label="Search decoder log"
            />
          </div>

          <div
            ref={scroller}
            className="min-h-0 flex-1 overflow-auto rounded-control border border-line [overflow-anchor:none]"
          >
            {group === null ? (
              <LogTable
                rows={rows}
                names={names}
                scroller={scroller}
                widths={widths}
                setWidths={setWidths}
                commit={commit}
              />
            ) : (
              <DecoderLogGroups node={wires.sink} rows={groups} by={group} scroller={scroller} />
            )}

            {shown === 0 && <FaceEmpty hint={emptyHint(wires, filter, source.isPending)} />}
          </div>
        </div>
        {source.isError && <FaceFault message={`Log unavailable: ${source.error.message}`} />}
      </FaceBody>
      <FaceFooter>
        <FaceStats>
          <Stat label="Shown" title="Rows in this view">
            {shown}
          </Stat>
          <Stat
            label={group === null ? "Stored" : "Groups"}
            title={group === null ? "Rows stored for this node" : "Groups in the stored rows"}
          >
            {total}
          </Stat>
          {cleared !== null && (
            <Stat label="Cleared" title="Rows removed by the last clear">
              {cleared}
            </Stat>
          )}
          {dropped !== null && (
            <Stat label="Dropped" title={dropped} tone="warn">
              {lost + droppedRows}
            </Stat>
          )}
        </FaceStats>
        <DownloadMenu choices={logDownloads(query)} />
        <ConfirmButton
          label="Clear"
          title="Remove every stored row this node can see"
          disabled={clearMut.isPending}
          onConfirm={() => clearMut.mutate()}
        />
      </FaceFooter>
    </>
  );
}

function emptyHint(wires: WireScope, filter: LogFilter, pending: boolean): string | undefined {
  if (!wires.wired) {
    return undefined;
  }
  if (pending) {
    return "Loading";
  }
  return isFiltered(filter) ? "No rows match" : "Nothing logged yet";
}

function LogTable({
  rows,
  names,
  scroller,
  widths,
  setWidths,
  commit,
}: {
  rows: readonly LogRow[];
  names: NodeNames;
  scroller: RefObject<HTMLDivElement | null>;
  widths: ColumnWidths;
  setWidths: (update: (widths: ColumnWidths) => ColumnWidths) => void;
  commit: () => void;
}) {
  const [opened, setOpened] = useState<string | null>(null);
  const kindLabel = useKindLabel();
  const ids = rowIds(rows);
  const toggle = (id: string): void => setOpened((current) => (current === id ? null : id));
  return (
    <WindowedTable
      scroller={scroller}
      keys={ids}
      pinned={opened}
      columns={LOG_COLUMNS.length}
      className="table-fixed border-collapse text-xs"
      style={{ width: totalColumnWidth(widths), minWidth: "100%" }}
      head={<LogHead widths={widths} setWidths={setWidths} commit={commit} />}
      renderRow={(index) => {
        const row = rows[index];
        const id = ids[index] ?? "";
        return (
          row !== undefined && (
            <LogRows
              id={id}
              row={row}
              station={stationOf(row, names)}
              kind={kindLabel(row.kind)}
              striped={stripedAt(index, rows.length)}
              open={opened === id}
              onToggle={toggle}
            />
          )
        );
      }}
    />
  );
}

function LogHead({
  widths,
  setWidths,
  commit,
}: {
  widths: ColumnWidths;
  setWidths: (update: (widths: ColumnWidths) => ColumnWidths) => void;
  commit: () => void;
}) {
  return (
    <>
      <colgroup>
        {LOG_COLUMNS.map((column) => (
          <col
            key={column.key}
            style={column.key === FLEX_COLUMN ? undefined : { width: widths[column.key] }}
          />
        ))}
      </colgroup>
      <thead className="sticky top-0 bg-panel">
        <tr className="border-b border-line">
          {LOG_COLUMNS.map((column) => {
            const last = column.key === FLEX_COLUMN;
            return (
              <th
                key={column.key}
                className={`${TABLE_HEAD} relative ${column.key === "freq" ? "text-right" : ""}`}
              >
                <span className="block truncate">{column.label}</span>
                {!last && (
                  <ColumnHandle
                    label={column.label}
                    width={widths[column.key]}
                    onResize={(px) => setWidths((w) => resizeColumn(w, column.key, px))}
                    onCommit={commit}
                  />
                )}
              </th>
            );
          })}
        </tr>
      </thead>
    </>
  );
}

function ColumnHandle({
  label,
  width,
  onResize,
  onCommit,
}: {
  label: string;
  width: number;
  onResize: (px: number) => void;
  onCommit: () => void;
}) {
  const drag = useRef<{ x: number; width: number } | null>(null);
  const [dragging, setDragging] = useState(false);
  return (
    <span
      role="separator"
      aria-orientation="vertical"
      aria-label={`Resize ${label} column`}
      tabIndex={0}
      className="group absolute inset-y-0 -right-[5px] z-10 flex w-[9px] cursor-col-resize touch-none justify-center focus-visible:outline-none touch:before:absolute touch:before:inset-y-0 touch:before:-inset-x-2"
      onPointerDown={(event) => {
        event.preventDefault();
        event.stopPropagation();
        drag.current = { x: event.clientX, width };
        setDragging(true);
        event.currentTarget.setPointerCapture(event.pointerId);
      }}
      onPointerMove={(event) => {
        const start = drag.current;
        if (start !== null) {
          onResize(start.width + event.clientX - start.x);
        }
      }}
      onPointerUp={(event) => {
        if (drag.current !== null) {
          drag.current = null;
          event.currentTarget.releasePointerCapture(event.pointerId);
          onCommit();
        }
      }}
      onLostPointerCapture={() => {
        drag.current = null;
        setDragging(false);
      }}
      onKeyDown={(event) => {
        const step =
          event.key === "ArrowLeft" ? -COLUMN_STEP : event.key === "ArrowRight" ? COLUMN_STEP : 0;
        if (step !== 0) {
          event.preventDefault();
          onResize(width + step);
          onCommit();
        }
      }}
    >
      <span
        className={`w-[3px] transition-colors group-hover:bg-accent group-focus-visible:bg-accent ${
          dragging ? "bg-accent" : "bg-transparent"
        }`}
      />
    </span>
  );
}

function LogRows({
  id,
  row,
  station,
  kind,
  striped,
  open,
  onToggle,
}: {
  id: string;
  row: LogRow;
  station: string | null;
  kind: string;
  striped: boolean;
  open: boolean;
  onToggle: (id: string) => void;
}) {
  return (
    <>
      <tr
        className={tableRow(striped)}
        aria-expanded={open}
        tabIndex={0}
        onClick={() => onToggle(id)}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            onToggle(id);
          }
        }}
      >
        <td className={`${TABLE_CELL} truncate tabular-nums text-ink-dim`} title={row.at}>
          {formatClock(row.at)}
        </td>
        <td className={`${TABLE_TEXT} truncate text-ink-dim`}>{kind}</td>
        <td className={`${TABLE_CELL} truncate text-right tabular-nums text-ink`}>
          {formatMhz(row.freqHz)}
        </td>
        <td
          className={`${TABLE_CELL} truncate ${row.station === null ? "text-ink-dim" : "text-ink"}`}
          title={row.callsign === null ? (station ?? undefined) : callsignTitle(row.callsign)}
        >
          {station ?? "-"}
          {row.callsign !== null && (
            <span className="ml-1 text-ink-dim">{row.callsign.country}</span>
          )}
        </td>
        <td className={`${TABLE_TEXT} truncate text-ink`} title={row.summary}>
          {row.summary}
          {row.repeats > 1 && <span className="ml-1 text-ink-dim">{`x${row.repeats}`}</span>}
        </td>
      </tr>
      {open && (
        <tr className="bg-panel-2">
          <td colSpan={LOG_COLUMNS.length} className="px-3 py-2">
            <RowDetail row={row} />
          </td>
        </tr>
      )}
    </>
  );
}

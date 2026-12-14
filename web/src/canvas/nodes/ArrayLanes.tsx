import { AutoToggle } from "../../components/AgcAuto";
import { GainMeter, MeterBar, MeterRow } from "../../components/face/Meter";
import { NumberField } from "../../components/NumberField";
import { SettingRow, Settings } from "../../components/Settings";
import { Unit } from "../../components/Unit";
import { useDebouncedCommit } from "../../components/useDebouncedCommit";
import { ARRAY_LIMITS } from "../../lib/limits";
import type { ArrayStatus } from "../../lib/types";
import { Inspect, InspectSection } from "../inspector";
import { useArrayGain, useArrayTrim } from "./ArraySettings";
import { type ArrayLaneRow, laneQualityPercent, laneTitle, trimmedLane } from "./arrayNode";
import { FaceEmpty } from "./NodeShell";

const GAIN_DB = ARRAY_LIMITS.gain_db;
const TRIM_DB = ARRAY_LIMITS.trim_db;

export function ArrayLanes({
  node,
  rows,
  status,
}: {
  node: string;
  rows: readonly ArrayLaneRow[];
  status: ArrayStatus | undefined;
}) {
  if (rows.length === 0) {
    return <FaceEmpty />;
  }
  return (
    <div className="flex flex-col gap-px border-t border-line p-2">
      <Inspect node={node}>
        <InspectSection label="Gain">
          <GainRow node={node} status={status} />
          <TrimRows node={node} rows={rows} status={status} />
        </InspectSection>
      </Inspect>
      <div role="list" aria-label="Lanes" className="flex flex-col gap-px">
        {rows.map((row) => (
          <LaneRow key={row.port} row={row} />
        ))}
      </div>
    </div>
  );
}

function GainRow({ node, status }: { node: string; status: ArrayStatus | undefined }) {
  const { setGain, pending } = useArrayGain(node);
  const range = status?.gain_range_db;
  const auto = status?.gain.kind === "auto";
  const held = status?.gain.kind === "manual" ? status.gain.db : (status?.gain_db ?? GAIN_DB.min);
  const off = status === undefined || pending;
  const slider = useDebouncedCommit((db) => setGain({ kind: "manual", db }));
  const shown = slider.pending ?? held;
  return (
    <MeterRow
      label="Gain"
      title="One gain for every lane"
      meter={
        <GainMeter
          label="Gain"
          className="min-w-0 flex-1"
          min={Math.max(GAIN_DB.min, range?.min ?? GAIN_DB.min)}
          max={Math.min(GAIN_DB.max, range?.max ?? GAIN_DB.max)}
          step={range?.step ?? 0.1}
          value={shown}
          auto={auto}
          disabled={off || auto}
          onChange={slider.change}
        />
      }
      readout={
        <>
          {shown.toFixed(1)} <Unit symbol="dB" className="text-ink-faint" />
        </>
      }
      trailing={
        <AutoToggle
          label="Auto gain"
          pressed={auto}
          title="Array picks one gain for every lane. Needs a cal source."
          disabled={off}
          onChange={(on) => {
            slider.cancel();
            setGain(on ? { kind: "auto" } : { kind: "manual", db: held });
          }}
        />
      }
    />
  );
}

function TrimRows({
  node,
  rows,
  status,
}: {
  node: string;
  rows: readonly ArrayLaneRow[];
  status: ArrayStatus | undefined;
}) {
  const { setTrim, pending } = useArrayTrim(node);
  const trims = status?.trim_db ?? [];
  return (
    <Settings>
      {rows.map((row) => (
        <SettingRow
          key={row.port}
          label={`L${row.lane} trim`}
          title="This lane's gain against the array's"
        >
          <NumberField
            label={`Lane ${row.lane} trim`}
            unit="dB"
            value={trims[row.lane - 1] ?? 0}
            min={TRIM_DB.min}
            max={TRIM_DB.max}
            step={0.5}
            disabled={status === undefined || pending}
            onCommit={(db) => setTrim(trimmedLane(trims, row.lane, db))}
          />
        </SettingRow>
      ))}
    </Settings>
  );
}

function LaneRow({ row }: { row: ArrayLaneRow }) {
  const lane = row.status;
  const quality = lane === null ? 0 : laneQualityPercent(lane.coherence);
  return (
    <div role="listitem" title={laneTitle(row)}>
      <MeterRow
        port={row.port}
        label={<span className="truncate font-mono text-2xs text-hue-indigo">L{row.lane}</span>}
        meter={
          <MeterBar
            label={`Lane ${row.lane} quality`}
            value={quality / 100}
            valueText={lane === null ? undefined : `${quality}%`}
          />
        }
        readout={
          lane === null ? (
            <span className="text-ink-faint">–</span>
          ) : (
            <span className={lane.clipping ? "text-danger" : undefined}>
              {lane.gain_db.toFixed(1)} <Unit symbol="dB" className="text-ink-faint" />
            </span>
          )
        }
        trailing={
          <span className="text-right font-mono text-xs tabular-nums text-ink-dim">
            {lane === null ? (
              <span className="text-ink-faint">–</span>
            ) : (
              `${lane.phase_deg.toFixed(0)}°`
            )}
          </span>
        }
      />
    </div>
  );
}

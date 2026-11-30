import { useMutation, useQueryClient } from "@tanstack/react-query";
import { X } from "lucide-react";
import { Inspect, InspectSection } from "../canvas/inspector";
import { FaceBody, FaceEmpty, FaceFooter } from "../canvas/nodes/NodeShell";
import { nodeAction, STATE_KEY } from "../lib/api";
import { useScannerStore } from "../lib/scanner";
import type {
  BandPlan,
  ChannelInfo,
  DeviceSet,
  ScanAction,
  ScanMode,
  ScannerStatus,
  ScanRange,
  ScanSettings,
} from "../lib/types";
import { useBandPlan } from "../lib/useBandPlan";
import { Button } from "./BaseControls";
import { BTN, BTN_SM, FACE_BTN, FACE_BTN_DANGER, listItem } from "./controls";
import { ChipField, Chips, ChoiceChip, NumberChip, SettingChip, ToggleChip } from "./face/Chips";
import { FaceFault } from "./face/Fault";
import { Readout, Readouts } from "./face/Readouts";
import { FaceStats, Stat } from "./face/Stats";
import { MHZ_DIGITS } from "./format";
import { Icon } from "./Icon";
import { NumberField, OptionalNumberField } from "./NumberField";
import { rowKeys } from "./rowKeys";
import {
  applyPreset,
  channelName,
  formatDb,
  formatMhz,
  formatRound,
  liveStatus,
  MIN_STEP_KHZ,
  presetIn,
  rangeNeed,
  rangeProblem,
  recentHeard,
  scanPresets,
  stateLabel,
  sweepKind,
  targetCount,
  withHz,
  withoutHz,
} from "./scanner";

const SCAN_MODES = [
  { value: "targets", label: "Listed", title: "Stop on the first busy frequency" },
  { value: "close_call", label: "Strongest", title: "Stop on the strongest signal nearby" },
  { value: "all", label: "All", title: "Visit every busy frequency once, then finish" },
] as const;

export function ScannerPanel({
  node,
  active,
  channel,
  unwired,
  settings,
  onSettings,
}: {
  node: string;
  active: DeviceSet | null;
  channel: ChannelInfo | null;
  unwired: boolean;
  settings: ScanSettings;
  onSettings: (next: ScanSettings) => void;
}) {
  const queryClient = useQueryClient();
  const { plan } = useBandPlan();
  const pushed = useScannerStore((s) => s.byNode[node]);
  const forgetLive = useScannerStore((s) => s.forget);
  const status = liveStatus(active, node, pushed);
  const invalidate = (): void => void queryClient.invalidateQueries({ queryKey: STATE_KEY });
  const scan = (action: ScanAction) => () => nodeAction(node, { action: "scan", with: action });

  const startMut = useMutation({
    mutationFn: scan("start"),
    onSettled: invalidate,
  });
  const stopMut = useMutation({
    mutationFn: scan("stop"),
    onSuccess: () => forgetLive([node]),
    onSettled: invalidate,
  });
  const skipMut = useMutation({
    mutationFn: scan("skip"),
    onSettled: invalidate,
  });
  const jumpMut = useMutation({
    mutationFn: (hz: number) => scan({ jump: { hz } })(),
    onSettled: invalidate,
  });

  const need = unwired ? null : rangeNeed(settings);
  const problem = rangeProblem(settings);
  const busy = startMut.isPending || stopMut.isPending || skipMut.isPending || jumpMut.isPending;
  const decoder = active !== null && channel !== null;
  return (
    <>
      <FaceBody>
        <ScanReadouts
          status={status}
          settings={settings}
          active={active}
          channel={channel}
          plan={plan}
          onJump={
            status !== null && decoder && !busy && status.state !== "done" ? jumpMut.mutate : null
          }
        />
        {need !== null ? (
          <FaceEmpty hint={need} />
        ) : (
          <ScanFault status={status} unwired={unwired} problem={problem} />
        )}
      </FaceBody>

      {status === null && (
        <Inspect node={node}>
          <ScanSetup
            settings={settings}
            onSettings={onSettings}
            plan={plan}
            firmwareSweep={active?.capabilities.hardware_sweep === true}
          />
        </Inspect>
      )}

      <FaceFooter>
        <ScanStats status={status} settings={settings} problem={problem} />
        {status !== null && decoder ? (
          <>
            <Button
              type="button"
              className={FACE_BTN}
              disabled={busy || status.state !== "holding"}
              title="Leave this frequency and lock it out"
              onClick={() => skipMut.mutate()}
            >
              Skip
            </Button>
            <Button
              type="button"
              className={status.state === "done" ? FACE_BTN : FACE_BTN_DANGER}
              disabled={busy}
              onClick={() => stopMut.mutate()}
            >
              {status.state === "done" ? "Close" : "Stop scan"}
            </Button>
          </>
        ) : (
          <Button
            type="button"
            className={FACE_BTN}
            disabled={!decoder || busy || unwired || need !== null || problem !== null}
            onClick={() => startMut.mutate()}
          >
            Start scan
          </Button>
        )}
      </FaceFooter>
    </>
  );
}

function nextRange(settings: ScanSettings): ScanRange {
  const last = settings.ranges?.at(-1);
  return last ?? { start_hz: 145_600_000, stop_hz: 145_800_000, step_hz: 12_500 };
}

function ScanFault({
  status,
  unwired,
  problem,
}: {
  status: ScannerStatus | null;
  unwired: boolean;
  problem: string | null;
}) {
  if (status === null) {
    return problem === null ? null : <FaceFault message={problem} />;
  }
  return unwired || status.error == null ? null : <FaceFault message={status.error} />;
}

/** The scan readouts, the same rows idle and scanning so the face keeps its shape. */
export function ScanReadouts({
  status,
  settings,
  active,
  channel,
  plan,
  onJump,
}: {
  status: ScannerStatus | null;
  settings: ScanSettings;
  active: DeviceSet | null;
  channel: ChannelInfo | null;
  plan: BandPlan | null;
  onJump: ((hz: number) => void) | null;
}) {
  const mode = SCAN_MODES.find(
    (entry) => entry.value === ((status?.settings ?? settings).mode ?? "targets"),
  );
  return (
    <Readouts ruled={false}>
      <Readout label="Feeds">
        {channel === null
          ? null
          : `${channel.settings.params.type} at ${formatMhz(channel.settings.frequency_hz)}`}
      </Readout>
      <Readout label="State">
        {status === null ? null : (
          <span className={status.state === "scanning" ? "" : "text-accent"}>
            {stateLabel(status)}
          </span>
        )}
      </Readout>
      <Readout label="Frequency">{status === null ? null : heldAt(status, plan)}</Readout>
      <Readout label="Over noise">
        {status === null ? null : formatDb(status.current_snr_db)}
      </Readout>
      <Readout label="Heard" title="Last busy frequencies, newest first. Click one to hold it.">
        {status === null ? null : <HeardList status={status} onJump={onJump} />}
      </Readout>
      <Readout label="Find">{mode?.label ?? "-"}</Readout>
      <Readout label="Sweep">{sweepKind(active, status)}</Readout>
      <Readout label="Span">
        {status === null ? null : `${formatMhz(status.first_hz)} to ${formatMhz(status.last_hz)}`}
      </Readout>
    </Readouts>
  );
}

function heldAt(status: ScannerStatus, plan: BandPlan | null): string {
  const name = channelName(plan, status.current_hz);
  return name === null ? formatMhz(status.current_hz) : `${formatMhz(status.current_hz)} ${name}`;
}

function HeardList({
  status,
  onJump,
}: {
  status: ScannerStatus;
  onJump: ((hz: number) => void) | null;
}) {
  const heard = recentHeard(status);
  if (heard.length === 0) {
    return "-";
  }
  return (
    <span className="flex gap-1.5">
      {heard.map((hz) => (
        <Button
          key={hz}
          type="button"
          className={`hover:text-accent hover:underline ${hz === status.current_hz ? "text-accent" : ""}`}
          disabled={onJump === null}
          aria-label={`Hold ${formatMhz(hz)}`}
          onClick={() => onJump?.(hz)}
        >
          {formatMhz(hz)}
        </Button>
      ))}
    </span>
  );
}

/** The scan counters, at zero before the first scan so the footer keeps its shape. */
export function ScanStats({
  status,
  settings,
  problem,
}: {
  status: ScannerStatus | null;
  settings: ScanSettings;
  problem: string | null;
}) {
  const planned = problem === null ? targetCount(settings) : "-";
  const locked = (status?.settings ?? settings).lockouts?.length ?? 0;
  return (
    <FaceStats>
      <Stat label="Targets" title="Frequencies per sweep">
        {status?.targets ?? planned}
      </Stat>
      <Stat label="Sweeps" title="Sweeps finished">
        {status?.sweeps ?? 0}
      </Stat>
      <Stat label="Hits" title="Signals held">
        {status?.hits ?? 0}
      </Stat>
      <Stat label="Round" title="Time to check every target once">
        {formatRound(status?.round_ms)}
      </Stat>
      <Stat label="Locked" title="Frequencies locked out">
        {locked}
      </Stat>
    </FaceStats>
  );
}

function ScanSetup({
  settings,
  onSettings,
  plan,
  firmwareSweep,
}: {
  settings: ScanSettings;
  onSettings: (next: ScanSettings) => void;
  plan: BandPlan | null;
  firmwareSweep: boolean;
}) {
  const mode: ScanMode = settings.mode ?? "targets";
  const ranges = settings.ranges ?? [];
  const patch = (next: Partial<ScanSettings>): void => onSettings({ ...settings, ...next });
  const patchRange = (index: number, next: Partial<ScanRange>): void =>
    patch({ ranges: ranges.map((r, i) => (i === index ? { ...r, ...next } : r)) });
  const keys = rowKeys(ranges);
  return (
    <>
      <InspectSection label="Frequencies">
        <Chips inset="none">
          <BandChip settings={settings} plan={plan} onSettings={onSettings} />
          {ranges.map((range, index) => (
            <RangeChip
              key={keys[index]}
              range={range}
              index={index}
              numbered={ranges.length > 1}
              onPatch={(next) => patchRange(index, next)}
              onRemove={() => patch({ ranges: ranges.filter((_, i) => i !== index) })}
            />
          ))}
          {(settings.frequencies ?? []).length > 0 && (
            <FrequencyListChip
              label="Channels"
              title="Listed channels"
              values={settings.frequencies ?? []}
              plan={plan}
              onChange={(frequencies) => patch({ frequencies })}
            />
          )}
        </Chips>
        <Button
          type="button"
          className={`${BTN} self-start`}
          onClick={() => patch({ ranges: [...ranges, nextRange(settings)] })}
        >
          Add range
        </Button>
      </InspectSection>
      <InspectSection label="Scan">
        <Chips inset="none">
          <ChoiceChip
            label="Find"
            title="Scan mode"
            value={mode}
            options={SCAN_MODES}
            onChange={(next) => patch({ mode: next })}
          />
          <NumberChip
            label="Over noise"
            title="How far over the noise floor counts as busy"
            unit="dB"
            value={settings.margin_db ?? 12}
            min={1}
            max={60}
            step={1}
            onCommit={(margin_db) => patch({ margin_db })}
          />
          {mode === "all" ? (
            <NumberChip
              label="Hold"
              title="Time on each busy frequency, long enough for the decoder to read it"
              unit="s"
              value={(settings.hold_ms ?? 5000) / 1000}
              min={0.5}
              max={120}
              step={0.5}
              onCommit={(seconds) => patch({ hold_ms: Math.round(seconds * 1000) })}
            />
          ) : (
            <FrequencyListChip
              label="Priority"
              title="Checked every 2 s and taken over anything else"
              values={settings.priority ?? []}
              plan={plan}
              addable
              onChange={(priority) => patch({ priority })}
            />
          )}
          {(settings.lockouts ?? []).length > 0 && (
            <FrequencyListChip
              label="Lockouts"
              title="Never held. Skip adds to this list."
              values={settings.lockouts ?? []}
              plan={plan}
              onChange={(lockouts) => patch({ lockouts })}
            />
          )}
          {firmwareSweep && (
            <ToggleChip
              label="Firmware sweep"
              title="Let the radio sweep itself"
              on={settings.hardware_sweep ?? true}
              onChange={(hardware_sweep) => patch({ hardware_sweep })}
            />
          )}
        </Chips>
      </InspectSection>
    </>
  );
}

function BandChip({
  settings,
  plan,
  onSettings,
}: {
  settings: ScanSettings;
  plan: BandPlan | null;
  onSettings: (next: ScanSettings) => void;
}) {
  const presets = scanPresets(plan);
  const current = presetIn(settings, presets);
  return (
    <SettingChip
      label="Band"
      value={current?.name ?? "Custom"}
      title="Fill the scan from the band plan"
      disabled={presets.length === 0}
      padded={false}
      width="w-64"
    >
      {(close) => (
        <div
          role="listbox"
          aria-label="Band"
          className="flex max-h-72 flex-col overflow-y-auto py-1"
        >
          {presets.map((preset) => (
            <Button
              key={preset.id}
              type="button"
              role="option"
              aria-selected={preset.id === current?.id}
              className={listItem(preset.id === current?.id, false)}
              onClick={() => {
                onSettings(applyPreset(settings, preset));
                close();
              }}
            >
              {preset.name}
            </Button>
          ))}
        </div>
      )}
    </SettingChip>
  );
}

function FrequencyListChip({
  label,
  title,
  values,
  plan,
  addable = false,
  onChange,
}: {
  label: string;
  title: string;
  values: readonly number[];
  plan: BandPlan | null;
  addable?: boolean;
  onChange: (next: number[]) => void;
}) {
  return (
    <SettingChip
      label={label}
      value={values.length === 0 ? "none" : String(values.length)}
      quiet={values.length === 0}
      title={title}
    >
      {() => (
        <div className="flex flex-col gap-1">
          <ul className="flex max-h-48 flex-col overflow-y-auto font-mono text-xs">
            {values.map((hz) => (
              <li key={hz} className="flex items-center justify-between gap-2">
                <span>
                  {formatMhz(hz)} {channelName(plan, hz)}
                </span>
                <Button
                  type="button"
                  className={`${BTN_SM} hover:text-danger`}
                  aria-label={`Remove ${formatMhz(hz)}`}
                  onClick={() => onChange(withoutHz(values, hz))}
                >
                  <Icon glyph={X} size={12} />
                </Button>
              </li>
            ))}
          </ul>
          {addable && (
            <ChipField label="Add">
              <OptionalNumberField
                className="min-w-0 flex-1"
                label={`Add ${label.toLowerCase()} frequency`}
                placeholder="MHz"
                value={null}
                min={0}
                step={0.0125}
                digits={MHZ_DIGITS}
                unit="MHz"
                onCommit={(added) =>
                  added !== null && added > 0 && onChange(withHz(values, Math.round(added * 1e6)))
                }
              />
            </ChipField>
          )}
        </div>
      )}
    </SettingChip>
  );
}

function mhz(hz: number): number {
  return Number((hz / 1e6).toFixed(MHZ_DIGITS));
}

function RangeChip({
  range,
  index,
  numbered,
  onPatch,
  onRemove,
}: {
  range: ScanRange;
  index: number;
  numbered: boolean;
  onPatch: (patch: Partial<ScanRange>) => void;
  onRemove: () => void;
}) {
  const name = `Range ${index + 1}`;
  const reversed = range.stop_hz < range.start_hz;
  return (
    <SettingChip
      label={numbered ? name : "Range"}
      value={`${mhz(range.start_hz)}-${mhz(range.stop_hz)}`}
      unit="MHz"
      title={`${name}, every ${range.step_hz / 1e3} kHz`}
      tone={reversed ? "danger" : undefined}
    >
      {(close) => (
        <div className="flex flex-col gap-2">
          <ChipField label="From">
            <NumberField
              className="min-w-0 flex-1"
              label={`${name} start`}
              value={mhz(range.start_hz)}
              min={0}
              step={0.1}
              digits={MHZ_DIGITS}
              onCommit={(start) => onPatch({ start_hz: Math.round(start * 1e6) })}
              unit="MHz"
            />
          </ChipField>
          <ChipField label="To">
            <NumberField
              className="min-w-0 flex-1"
              label={`${name} stop`}
              value={mhz(range.stop_hz)}
              min={0}
              step={0.1}
              digits={MHZ_DIGITS}
              invalid={reversed}
              onCommit={(stop) => onPatch({ stop_hz: Math.round(stop * 1e6) })}
              unit="MHz"
            />
          </ChipField>
          <ChipField label="Step">
            <NumberField
              className="min-w-0 flex-1"
              label={`${name} step`}
              value={range.step_hz / 1e3}
              min={MIN_STEP_KHZ}
              step={MIN_STEP_KHZ}
              onCommit={(step) => onPatch({ step_hz: Math.round(step * 1e3) })}
              unit="kHz"
            />
          </ChipField>
          <Button
            type="button"
            className={`${BTN_SM} self-start hover:text-danger`}
            aria-label={`Remove range ${index + 1}`}
            onClick={() => {
              onRemove();
              close();
            }}
          >
            <Icon glyph={X} size={12} />
            Remove
          </Button>
        </div>
      )}
    </SettingChip>
  );
}

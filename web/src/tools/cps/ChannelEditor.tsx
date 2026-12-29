import type { ReactNode } from "react";
import { Button } from "../../components/BaseControls";
import { ConfirmButton } from "../../components/ConfirmButton";
import { BTN, LABEL } from "../../components/controls";
import { SearchableSelect } from "../../components/SearchableSelect";
import { Select } from "../../components/Select";
import type {
  Codeplug,
  CodeplugChannel,
  CodeplugPower,
  RadioModelDescriptor,
} from "../../lib/types";
import { CommitField } from "./CommitField";
import { channelKind, formatMhz, formatTone } from "./cps";
import { useEntryExtras } from "./EntryExtras";
import { parseHz, parseTone, parseWhole, withChannel } from "./edit";
import { copiedChannel, entryNames, removed, renamed } from "./entries";
import { freeName } from "./settings";

const NONE = "";
const POWERS: { value: CodeplugPower; label: string }[] = [
  { value: "min", label: "Min" },
  { value: "low", label: "Low" },
  { value: "mid", label: "Mid" },
  { value: "high", label: "High" },
  { value: "max", label: "Max" },
];
const FM_ADMIT = [
  { value: "always", label: "Always" },
  { value: "channel_free", label: "Channel free" },
  { value: "tone_free", label: "Tone free" },
] as const;
const DMR_ADMIT = [
  { value: "always", label: "Always" },
  { value: "channel_free", label: "Channel free" },
  { value: "color_code_free", label: "Color code free" },
  { value: "different_color_code", label: "Other color code" },
] as const;

type Change = (change: Partial<CodeplugChannel>) => void;

export function Labelled({ name, children }: { name: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-1">
      <span className={LABEL}>{name}</span>
      {children}
    </div>
  );
}

export function ChannelEditor({
  codeplug,
  models,
  modelId,
  index,
  onSave,
  onPick,
}: {
  codeplug: Codeplug;
  models: readonly RadioModelDescriptor[];
  modelId: string | null | undefined;
  index: number;
  onSave: (codeplug: Codeplug) => void;
  onPick: (index: number) => void;
}) {
  const channel = codeplug.channels?.[index];
  const entry = ["channels", channel?.name] as const;
  const extras = useEntryExtras({ codeplug, models, modelId, entry, onSave });
  const add = () => {
    const name = freeName(channel?.name ?? "Channel", entryNames(codeplug, "channels"));
    onSave(copiedChannel(codeplug, index, name));
    onPick(channel === undefined ? 0 : index + 1);
  };
  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-end gap-2">
        {channel !== undefined && (
          <Fields
            codeplug={codeplug}
            channel={channel}
            onRename={(text) => {
              const next = renamed(codeplug, models, "channels", index, text);
              if (next !== null) {
                onSave(next);
              }
            }}
            onChange={(change) => onSave(withChannel(codeplug, index, change))}
          />
        )}
        <Button type="button" className={BTN} title="Copies the picked channel" onClick={add}>
          Add
        </Button>
        <ConfirmButton
          label="Remove"
          size="md"
          disabled={channel === undefined}
          onConfirm={() => {
            onSave(removed(codeplug, models, "channels", index));
            onPick(Math.max(0, index - 1));
          }}
        />
        {extras.button}
      </div>
      {extras.cells}
    </div>
  );
}

function Fields({
  codeplug,
  channel,
  onRename,
  onChange,
}: {
  codeplug: Codeplug;
  channel: CodeplugChannel;
  onRename: (text: string) => void;
  onChange: Change;
}) {
  const frequency = (field: "rx_hz" | "tx_hz") => (text: string) => {
    const hz = parseHz(text);
    if (hz !== null) {
      onChange({ [field]: hz });
    }
  };
  return (
    <>
      <Labelled name="Name">
        <CommitField label="Name" className="w-36" value={channel.name} onCommit={onRename} />
      </Labelled>
      <Labelled name="RX MHz">
        <CommitField
          label="RX MHz"
          value={formatMhz(channel.rx_hz)}
          onCommit={frequency("rx_hz")}
        />
      </Labelled>
      <Labelled name="TX MHz">
        <CommitField
          label="TX MHz"
          value={formatMhz(channel.tx_hz)}
          onCommit={frequency("tx_hz")}
        />
      </Labelled>
      <Labelled name="Mode">
        <Select
          label="Mode"
          className="w-20"
          value={channelKind(channel)}
          options={[
            { value: "fm", label: "FM" },
            { value: "dmr", label: "DMR" },
          ]}
          onChange={(mode) => onChange({ mode })}
        />
      </Labelled>
      <Labelled name="Power">
        <Select
          label="Power"
          className="w-24"
          value={channel.power ?? "mid"}
          options={POWERS}
          onChange={(power) => onChange({ power })}
        />
      </Labelled>
      <Labelled name="Transmit">
        <Select
          label="Transmit"
          className="w-20"
          value={channel.rx_only === true ? "off" : "on"}
          options={[
            { value: "on", label: "On" },
            { value: "off", label: "Off" },
          ]}
          onChange={(transmit) => onChange({ rx_only: transmit === "off" })}
        />
      </Labelled>
      <PickEntry
        label="Scan list"
        value={channel.scan_list}
        names={entryNames(codeplug, "scan_lists")}
        onChange={(scan_list) => onChange({ scan_list })}
      />
      {channel.mode === "dmr" ? (
        <DmrFields codeplug={codeplug} channel={channel} onChange={onChange} />
      ) : (
        <FmFields channel={channel} onChange={onChange} />
      )}
    </>
  );
}

export function PickEntry({
  label,
  value,
  names,
  onChange,
}: {
  label: string;
  value: string | null | undefined;
  names: readonly string[];
  onChange: (name: string | null) => void;
}) {
  return (
    <Labelled name={label}>
      <SearchableSelect
        label={label}
        className="w-36"
        value={value ?? NONE}
        options={[
          { value: NONE, label: "None" },
          ...names.map((name) => ({ value: name, label: name })),
        ]}
        onChange={(name) => onChange(name === NONE ? null : name)}
      />
    </Labelled>
  );
}

function FmFields({
  channel,
  onChange,
}: {
  channel: CodeplugChannel & { mode: "fm" };
  onChange: Change;
}) {
  const tone = (field: "rx_tone" | "tx_tone") => (text: string) => {
    const parsed = parseTone(text);
    if (parsed !== undefined) {
      onChange({ [field]: parsed });
    }
  };
  return (
    <>
      <Labelled name="Bandwidth">
        <Select
          label="Bandwidth"
          className="w-28"
          value={channel.bandwidth ?? "narrow"}
          options={[
            { value: "narrow", label: "12.5 kHz" },
            { value: "wide", label: "25 kHz" },
          ]}
          onChange={(bandwidth) => onChange({ bandwidth })}
        />
      </Labelled>
      {(["rx_tone", "tx_tone"] as const).map((field) => {
        const label = field === "rx_tone" ? "RX tone" : "TX tone";
        return (
          <div key={field} title="88.5 for CTCSS, D023N or D023I for DCS, empty for none">
            <Labelled name={label}>
              <CommitField
                label={label}
                className="w-20"
                placeholder="None"
                value={channel[field] == null ? "" : formatTone(channel[field])}
                onCommit={tone(field)}
              />
            </Labelled>
          </div>
        );
      })}
      <Labelled name="Allow TX">
        <Select
          label="Allow TX"
          className="w-36"
          value={channel.admit ?? "always"}
          options={FM_ADMIT}
          onChange={(admit) => onChange({ admit })}
        />
      </Labelled>
    </>
  );
}

function DmrFields({
  codeplug,
  channel,
  onChange,
}: {
  codeplug: Codeplug;
  channel: CodeplugChannel & { mode: "dmr" };
  onChange: Change;
}) {
  return (
    <>
      <Labelled name="Color code">
        <CommitField
          label="Color code"
          className="w-16"
          value={String(channel.color_code ?? 1)}
          onCommit={(text) => {
            const code = parseWhole(text, 0, 15);
            if (code !== null) {
              onChange({ color_code: code });
            }
          }}
        />
      </Labelled>
      <Labelled name="Time slot">
        <Select
          label="Time slot"
          className="w-16"
          value={channel.time_slot ?? "one"}
          options={[
            { value: "one", label: "1" },
            { value: "two", label: "2" },
          ]}
          onChange={(slot) => onChange({ time_slot: slot })}
        />
      </Labelled>
      <PickEntry
        label="Talkgroup"
        value={channel.contact}
        names={entryNames(codeplug, "contacts")}
        onChange={(contact) => onChange({ contact })}
      />
      <PickEntry
        label="Group list"
        value={channel.group_list}
        names={entryNames(codeplug, "group_lists")}
        onChange={(group_list) => onChange({ group_list })}
      />
      <PickEntry
        label="Radio ID"
        value={channel.radio_id}
        names={entryNames(codeplug, "radio_ids")}
        onChange={(radio_id) => onChange({ radio_id })}
      />
      <PickEntry
        label="Key"
        value={channel.key}
        names={entryNames(codeplug, "keys")}
        onChange={(key) => onChange({ key })}
      />
      <Labelled name="Allow TX">
        <Select
          label="Allow TX"
          className="w-36"
          value={channel.admit ?? "always"}
          options={DMR_ADMIT}
          onChange={(admit) => onChange({ admit })}
        />
      </Labelled>
    </>
  );
}

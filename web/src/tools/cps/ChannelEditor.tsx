import { Select } from "../../components/Select";
import type {
  Codeplug,
  CodeplugChannel,
  CodeplugPower,
  RadioModelDescriptor,
} from "../../lib/types";
import { CommitField } from "./CommitField";
import { channelKind, formatMhz, formatShiftField, formatTone } from "./cps";
import { EntryExtras } from "./EntryExtras";
import { parseHz, parseShift, parseTone, parseWhole, withChannel } from "./edit";
import { entryNames, removed, renamed } from "./entries";
import { EntryName, FieldGroup, Labelled, PickEntry } from "./Inspector";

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
  if (channel === undefined) {
    return null;
  }
  const change: Change = (next) => onSave(withChannel(codeplug, index, next));
  return (
    <>
      <EntryName
        name={channel.name}
        onRename={(text) => {
          const next = renamed(codeplug, models, "channels", index, text);
          if (next !== null) {
            onSave(next);
          }
        }}
        onRemove={() => {
          onSave(removed(codeplug, models, "channels", index));
          onPick(Math.max(0, index - 1));
        }}
      />
      <FrequencyFields channel={channel} onChange={change} />
      {channel.mode === "dmr" ? (
        <DmrFields codeplug={codeplug} channel={channel} onChange={change} />
      ) : (
        <FmFields channel={channel} onChange={change} />
      )}
      <FieldGroup name="Scanning">
        <PickEntry
          label="Scan list"
          value={channel.scan_list}
          names={entryNames(codeplug, "scan_lists")}
          onChange={(scan_list) => change({ scan_list })}
        />
      </FieldGroup>
      <EntryExtras
        codeplug={codeplug}
        models={models}
        modelId={modelId}
        entry={["channels", channel.name]}
        onSave={onSave}
      />
    </>
  );
}

function FrequencyFields({ channel, onChange }: { channel: CodeplugChannel; onChange: Change }) {
  const frequency = (field: "rx_hz" | "tx_hz") => (text: string) => {
    const hz = parseHz(text);
    if (hz !== null) {
      onChange({ [field]: hz });
    }
  };
  return (
    <FieldGroup name="Frequency">
      <Labelled name="RX MHz">
        <CommitField
          label="RX MHz"
          className="w-full"
          value={formatMhz(channel.rx_hz)}
          onCommit={frequency("rx_hz")}
        />
      </Labelled>
      <Labelled name="TX MHz">
        <CommitField
          label="TX MHz"
          className="w-full"
          value={formatMhz(channel.tx_hz)}
          onCommit={frequency("tx_hz")}
        />
      </Labelled>
      <Labelled name="Shift MHz">
        <CommitField
          label="Shift MHz"
          className="w-full"
          value={formatShiftField(channel)}
          onCommit={(text) => {
            const shift = parseShift(text);
            if (shift !== null && channel.rx_hz + shift > 0) {
              onChange({ tx_hz: channel.rx_hz + shift });
            }
          }}
        />
      </Labelled>
      <Labelled name="Mode">
        <Select
          label="Mode"
          className="w-full"
          value={channelKind(channel)}
          options={[
            { value: "fm", label: "FM" },
            { value: "dmr", label: "DMR" },
          ]}
          onChange={(mode) => onChange({ mode })}
        />
      </Labelled>
      <Labelled name="Transmit">
        <Select
          label="Transmit"
          className="w-full"
          value={channel.rx_only === true ? "off" : "on"}
          options={[
            { value: "on", label: "On" },
            { value: "off", label: "Off" },
          ]}
          onChange={(transmit) => onChange({ rx_only: transmit === "off" })}
        />
      </Labelled>
      <Labelled name="Power">
        <Select
          label="Power"
          className="w-full"
          value={channel.power ?? "mid"}
          options={POWERS}
          onChange={(power) => onChange({ power })}
        />
      </Labelled>
    </FieldGroup>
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
    <FieldGroup name="FM">
      <Labelled name="Bandwidth">
        <Select
          label="Bandwidth"
          className="w-full"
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
                className="w-full"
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
          className="w-full"
          value={channel.admit ?? "always"}
          options={FM_ADMIT}
          onChange={(admit) => onChange({ admit })}
        />
      </Labelled>
    </FieldGroup>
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
    <FieldGroup name="DMR">
      <Labelled name="Color code">
        <CommitField
          label="Color code"
          className="w-full"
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
          className="w-full"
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
          className="w-full"
          value={channel.admit ?? "always"}
          options={DMR_ADMIT}
          onChange={(admit) => onChange({ admit })}
        />
      </Labelled>
    </FieldGroup>
  );
}

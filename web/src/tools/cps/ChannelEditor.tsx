import type { ReactNode } from "react";
import { LABEL } from "../../components/controls";
import { Select } from "../../components/Select";
import type { Codeplug, CodeplugChannel, CodeplugPower } from "../../lib/types";
import { CommitField } from "./CommitField";
import { formatMhz } from "./cps";
import { parseHz, parseWhole } from "./edit";

const NONE = "";
const POWERS: { value: CodeplugPower; label: string }[] = [
  { value: "low", label: "Low" },
  { value: "mid", label: "Mid" },
  { value: "high", label: "High" },
  { value: "max", label: "Max" },
];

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
  channel,
  onChange,
}: {
  codeplug: Codeplug;
  channel: CodeplugChannel;
  onChange: (change: Partial<CodeplugChannel>) => void;
}) {
  const frequency = (field: "rx_hz" | "tx_hz") => (text: string) => {
    const hz = parseHz(text);
    if (hz !== null) {
      onChange({ [field]: hz });
    }
  };
  return (
    <div className="flex flex-wrap items-end gap-2">
      <span className="w-32 truncate pb-1.5 text-xs text-ink">{channel.name}</span>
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
      {channel.mode === "dmr" && (
        <DmrFields codeplug={codeplug} channel={channel} onChange={onChange} />
      )}
    </div>
  );
}

function DmrFields({
  codeplug,
  channel,
  onChange,
}: {
  codeplug: Codeplug;
  channel: CodeplugChannel & { mode: "dmr" };
  onChange: (change: Partial<CodeplugChannel>) => void;
}) {
  const talkgroups = (codeplug.contacts ?? []).filter(
    (contact) => contact.kind !== "private" || contact.name === channel.contact,
  );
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
      <Labelled name="Talkgroup">
        <Select
          label="Talkgroup"
          className="w-40"
          value={channel.contact ?? NONE}
          options={[
            { value: NONE, label: "None" },
            ...talkgroups.map(({ name }) => ({ value: name, label: name })),
          ]}
          onChange={(name) => onChange({ contact: name === NONE ? null : name })}
        />
      </Labelled>
      <Labelled name="Key">
        <Select
          label="Key"
          className="w-32"
          value={channel.key ?? NONE}
          options={[
            { value: NONE, label: "None" },
            ...(codeplug.keys ?? []).map(({ name }) => ({ value: name, label: name })),
          ]}
          onChange={(name) => onChange({ key: name === NONE ? null : name })}
        />
      </Labelled>
    </>
  );
}

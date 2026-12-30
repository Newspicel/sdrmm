import { Plus } from "lucide-react";
import { useState } from "react";
import { Button } from "../../components/BaseControls";
import { BTN } from "../../components/controls";
import { Icon } from "../../components/Icon";
import { Select } from "../../components/Select";
import type { Codeplug, CodeplugChannel, RadioModelDescriptor } from "../../lib/types";
import { BandMap } from "./BandMap";
import { ChannelEditor } from "./ChannelEditor";
import { ContactsView } from "./ContactsView";
import { channelDetail, channelKind, formatMhz, formatShift, zoneChannels } from "./cps";
import { type Column, EntryTable, useFind } from "./EntryTable";
import { copiedChannel, type EntryList, entryNames } from "./entries";
import { ListAndEntry, TOOLBAR, Used } from "./Inspector";
import { KeysView } from "./KeysView";
import { MembersView } from "./MembersView";
import { RadioIdsView } from "./RadioIdsView";
import { SettingsView } from "./SettingsView";
import { freeName } from "./settings";

type Section = EntryList | "settings";

const SECTIONS: { value: Section; label: string }[] = [
  { value: "channels", label: "Channels" },
  { value: "zones", label: "Zones" },
  { value: "contacts", label: "Contacts" },
  { value: "group_lists", label: "Group lists" },
  { value: "scan_lists", label: "Scan lists" },
  { value: "radio_ids", label: "Radio IDs" },
  { value: "keys", label: "Keys" },
  { value: "settings", label: "Settings" },
];

interface ViewProps {
  codeplug: Codeplug;
  models: readonly RadioModelDescriptor[];
  /** The radio the codeplug is for, unless it is anyone's. */
  modelId: string | null | undefined;
  onSave: (codeplug: Codeplug) => void;
}

export function CodeplugView(props: ViewProps) {
  const [section, setSection] = useState<Section>("channels");
  const { codeplug } = props;
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <nav
        aria-label="Codeplug section"
        className="flex shrink-0 overflow-x-auto border-b border-line bg-panel px-1"
      >
        {SECTIONS.map(({ value, label }) => (
          <SectionTab
            key={value}
            label={label}
            count={value === "settings" ? null : (codeplug[value]?.length ?? 0)}
            open={value === section}
            onOpen={() => setSection(value)}
          />
        ))}
      </nav>
      {section === "channels" && <ChannelsView {...props} />}
      {(section === "zones" || section === "group_lists" || section === "scan_lists") && (
        <MembersView key={section} {...props} list={section} />
      )}
      {section === "contacts" && <ContactsView {...props} />}
      {section === "radio_ids" && <RadioIdsView {...props} />}
      {section === "keys" && <KeysView {...props} />}
      {section === "settings" && <SettingsView {...props} />}
    </div>
  );
}

function SectionTab({
  label,
  count,
  open,
  onOpen,
}: {
  label: string;
  count: number | null;
  open: boolean;
  onOpen: () => void;
}) {
  return (
    <Button
      type="button"
      aria-label={label}
      aria-current={open}
      className={`inline-flex h-9 shrink-0 items-center gap-1.5 border-b-2 px-2.5 text-xs font-medium transition-colors duration-100 ${
        open ? "border-accent text-ink" : "border-transparent text-ink-dim hover:text-ink"
      }`}
      onClick={onOpen}
    >
      {label}
      {count !== null && <span className="font-mono text-2xs text-ink-faint">{count}</span>}
    </Button>
  );
}

const CHANNEL_COLUMNS: readonly Column<CodeplugChannel>[] = [
  { label: "RX MHz", cell: (channel) => formatMhz(channel.rx_hz), strong: true },
  {
    label: "Shift",
    cell: (channel) => (channel.rx_only === true ? "RX only" : formatShift(channel)),
  },
  { label: "Mode", cell: (channel) => channelKind(channel).toUpperCase(), strong: true },
  { label: "Power", cell: (channel) => channel.power ?? "mid" },
  { label: "Detail", cell: channelDetail },
  { label: "Scan list", cell: (channel) => channel.scan_list ?? "-" },
];

const channelText = (channel: CodeplugChannel) =>
  [
    channel.name,
    formatMhz(channel.rx_hz),
    channelKind(channel),
    channelDetail(channel),
    channel.scan_list ?? "",
  ].join(" ");

const ANY_ZONE = -1;

function ChannelsView({ codeplug, models, modelId, onSave }: ViewProps) {
  const [picked, setPicked] = useState(0);
  const [zoneAt, setZoneAt] = useState(ANY_ZONE);
  const channels = codeplug.channels ?? [];
  const zones = codeplug.zones ?? [];
  const zone = zones[zoneAt];
  const find = useFind(channels, "Find a channel", channelText);
  const inZone = zone === undefined ? null : new Set(zoneChannels(zone));
  const shown = find.shown.filter(
    (index) => inZone === null || inZone.has(channels[index]?.name ?? ""),
  );
  const add = () => {
    const name = freeName(channels[picked]?.name ?? "Channel", entryNames(codeplug, "channels"));
    onSave(copiedChannel(codeplug, picked, name));
    setPicked(channels[picked] === undefined ? 0 : picked + 1);
    setZoneAt(ANY_ZONE);
    find.clear();
  };
  return (
    <>
      <BandMap channels={channels} shown={shown} picked={picked} onPick={setPicked} />
      <ListAndEntry
        list={
          <>
            <div className={TOOLBAR}>
              {find.field}
              <Select
                label="Zone"
                className="w-40"
                value={zone === undefined ? ANY_ZONE : zoneAt}
                options={[
                  { value: ANY_ZONE, label: "All zones" },
                  ...zones.map(({ name }, value) => ({ value, label: name })),
                ]}
                onChange={setZoneAt}
              />
              <Button type="button" className={BTN} title="Copies the picked channel" onClick={add}>
                <Icon glyph={Plus} />
                Add
              </Button>
              <Used
                count={channels.length}
                most={models.find(({ id }) => id === modelId)?.limits.channels}
              />
            </div>
            <EntryTable
              entries={channels}
              shown={shown}
              columns={CHANNEL_COLUMNS}
              picked={picked}
              onPick={setPicked}
            />
          </>
        }
        entry={
          <ChannelEditor
            codeplug={codeplug}
            models={models}
            modelId={modelId}
            index={picked}
            onSave={onSave}
            onPick={setPicked}
          />
        }
      />
    </>
  );
}

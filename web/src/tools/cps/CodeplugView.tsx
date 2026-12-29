import { useState } from "react";
import { Button } from "../../components/BaseControls";
import { TABLE_CELL, TABLE_HEAD } from "../../components/controls";
import { Segmented } from "../../components/Segmented";
import type { Codeplug, CodeplugChannel, RadioModelDescriptor } from "../../lib/types";
import { ChannelEditor } from "./ChannelEditor";
import { ContactsView } from "./ContactsView";
import { channelDetail, channelKind, formatMhz, formatShift } from "./cps";
import { KeysView } from "./KeysView";
import { type MemberList, MembersView } from "./MembersView";
import { RadioIdsView } from "./RadioIdsView";
import { SettingsView } from "./SettingsView";

type Section = "channels" | "contacts" | "ids" | "keys" | "settings" | MemberList;

const SECTIONS = [
  { value: "channels", label: "Channels" },
  { value: "zones", label: "Zones" },
  { value: "contacts", label: "Contacts" },
  { value: "group_lists", label: "Group lists" },
  { value: "scan_lists", label: "Scan lists" },
  { value: "ids", label: "Radio IDs" },
  { value: "keys", label: "Keys" },
  { value: "settings", label: "Settings" },
] as const;

const SCROLL = "min-h-0 flex-1 overflow-auto rounded-control border border-line";

export function CodeplugView({
  codeplug,
  models,
  modelId,
  onSave,
}: {
  codeplug: Codeplug;
  models: readonly RadioModelDescriptor[];
  /** The radio the codeplug is for, unless it is anyone's. */
  modelId: string | null | undefined;
  onSave: (codeplug: Codeplug) => void;
}) {
  const [section, setSection] = useState<Section>("channels");
  const [picked, setPicked] = useState(0);
  const shared = { codeplug, models, onSave };
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2">
      <Segmented
        label="Codeplug section"
        value={section}
        options={SECTIONS.map((entry) => ({ ...entry }))}
        onChange={setSection}
      />
      {section === "channels" && (
        <>
          <ChannelEditor {...shared} modelId={modelId} index={picked} onPick={setPicked} />
          <div className={SCROLL}>
            <Channels channels={codeplug.channels ?? []} picked={picked} onPick={setPicked} />
          </div>
        </>
      )}
      {(section === "zones" || section === "group_lists" || section === "scan_lists") && (
        <MembersView key={section} {...shared} modelId={modelId} list={section} />
      )}
      {section === "contacts" && <ContactsView {...shared} modelId={modelId} />}
      {section === "ids" && (
        <div className={SCROLL}>
          <RadioIdsView {...shared} />
        </div>
      )}
      {section === "keys" && (
        <div className={SCROLL}>
          <KeysView {...shared} />
        </div>
      )}
      {section === "settings" && <SettingsView {...shared} modelId={modelId} />}
    </div>
  );
}

function Channels({
  channels,
  picked,
  onPick,
}: {
  channels: CodeplugChannel[];
  picked: number;
  onPick: (index: number) => void;
}) {
  return (
    <table className="w-full border-collapse">
      <thead className="sticky top-0 bg-panel-3">
        <tr>
          <th className={TABLE_HEAD}>#</th>
          <th className={TABLE_HEAD}>Name</th>
          <th className={TABLE_HEAD}>RX MHz</th>
          <th className={TABLE_HEAD}>Shift</th>
          <th className={TABLE_HEAD}>Mode</th>
          <th className={TABLE_HEAD}>Power</th>
          <th className={TABLE_HEAD}>Detail</th>
          <th className={TABLE_HEAD}>Scan list</th>
        </tr>
      </thead>
      <tbody>
        {channels.map((channel, index) => (
          <tr
            key={`${channel.name}-${index}`}
            className={`border-t border-line ${index === picked ? "bg-panel-2" : ""}`}
          >
            <td className={`${TABLE_CELL} text-ink-faint`}>{index + 1}</td>
            <td className={TABLE_CELL}>
              <Button
                type="button"
                className="w-full text-left text-ink"
                onClick={() => onPick(index)}
              >
                {channel.name}
              </Button>
            </td>
            <td className={TABLE_CELL}>{formatMhz(channel.rx_hz)}</td>
            <td className={`${TABLE_CELL} text-ink-dim`}>{formatShift(channel)}</td>
            <td className={TABLE_CELL}>{channelKind(channel).toUpperCase()}</td>
            <td className={`${TABLE_CELL} text-ink-dim`}>{channel.power ?? "mid"}</td>
            <td className={`${TABLE_CELL} text-ink-dim`}>{channelDetail(channel)}</td>
            <td className={`${TABLE_CELL} text-ink-dim`}>{channel.scan_list ?? "-"}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

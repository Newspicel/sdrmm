import { Plus } from "lucide-react";
import { useState } from "react";
import { Button } from "../../components/BaseControls";
import { BTN } from "../../components/controls";
import { Icon } from "../../components/Icon";
import { SearchableSelect } from "../../components/SearchableSelect";
import { Select } from "../../components/Select";
import type {
  Codeplug,
  CodeplugScanList,
  CodeplugZone,
  RadioModelDescriptor,
} from "../../lib/types";
import { CommitField } from "./CommitField";
import { zoneChannels } from "./cps";
import { EntryTable, useFind } from "./EntryTable";
import { parseWhole } from "./edit";
import { entryNames, removed, renamed } from "./entries";
import { EntryName, FieldGroup, Labelled, ListAndEntry, TOOLBAR, Used } from "./Inspector";
import { AS_ON_RADIO, NameList } from "./SettingFields";
import { freeName } from "./settings";

export type MemberList = "group_lists" | "scan_lists" | "zones";

const HEADS: Record<MemberList, [entry: string, members: string]> = {
  zones: ["Zone", "Channels"],
  group_lists: ["Group list", "Contacts"],
  scan_lists: ["Scan list", "Channels"],
};

const REVERTS = [
  { value: "selected", label: "Selected" },
  { value: "last_called", label: "Last called" },
  { value: "last_used", label: "Last used" },
  { value: "primary", label: "Priority 1" },
  { value: "secondary", label: "Priority 2" },
] as const;

const OFF = "off";
const SELECTED = "selected";
const NAMED = "name:";
const MAX_SCAN_MS = 60_000;

function members(codeplug: Codeplug, list: MemberList, index: number): string[] {
  switch (list) {
    case "zones": {
      const zone = codeplug.zones?.[index];
      return zone === undefined ? [] : zoneChannels(zone);
    }
    case "group_lists":
      return codeplug.group_lists?.[index]?.contacts ?? [];
    case "scan_lists":
      return codeplug.scan_lists?.[index]?.channels ?? [];
  }
}

function withEntry<T>(entries: readonly T[] | undefined, index: number, change: Partial<T>): T[] {
  return (entries ?? []).map((entry, at) => (at === index ? { ...entry, ...change } : entry));
}

/** Keeps the channels of side B there and the current ones, as long as they stay in the zone. */
function zoneSides(zone: CodeplugZone | undefined, names: string[]): Partial<CodeplugZone> {
  const sideB = new Set(zone?.channels_b ?? []);
  const kept = (name: string | null | undefined) =>
    name != null && names.includes(name) ? name : null;
  return {
    current_a: kept(zone?.current_a),
    current_b: kept(zone?.current_b),
    channels_a: names.filter((name) => !sideB.has(name)),
    channels_b: names.filter((name) => sideB.has(name)),
  };
}

function withMembers(
  codeplug: Codeplug,
  list: MemberList,
  index: number,
  names: string[],
): Codeplug {
  switch (list) {
    case "zones": {
      const { zones } = codeplug;
      return { ...codeplug, zones: withEntry(zones, index, zoneSides(zones?.[index], names)) };
    }
    case "group_lists":
      return {
        ...codeplug,
        group_lists: withEntry(codeplug.group_lists, index, { contacts: names }),
      };
    case "scan_lists":
      return {
        ...codeplug,
        scan_lists: withEntry(codeplug.scan_lists, index, { channels: names }),
      };
  }
}

interface MembersProps {
  codeplug: Codeplug;
  models: readonly RadioModelDescriptor[];
  modelId: string | null | undefined;
  list: MemberList;
  onSave: (codeplug: Codeplug) => void;
}

/** Zones, group lists and scan lists: entries with a name that hold others in order. */
export function MembersView(props: MembersProps) {
  const { codeplug, models, modelId, list, onSave } = props;
  const [picked, setPicked] = useState(0);
  const [head, membersHead] = HEADS[list];
  const names = entryNames(codeplug, list);
  const rows = names.map((name, index) => ({ name, held: members(codeplug, list, index) }));
  const find = useFind(
    rows,
    `Find a ${head.toLowerCase()}`,
    ({ name, held }) => `${name} ${held.join(" ")}`,
  );
  return (
    <ListAndEntry
      list={
        <>
          <div className={TOOLBAR}>
            {find.field}
            <Button
              type="button"
              className={BTN}
              onClick={() => {
                const entry = { name: freeName(head, names) };
                onSave({ ...codeplug, [list]: [...(codeplug[list] ?? []), entry] });
                setPicked(names.length);
                find.clear();
              }}
            >
              <Icon glyph={Plus} />
              Add
            </Button>
            <Used
              count={names.length}
              most={models.find((model) => model.id === modelId)?.limits[list]}
            />
          </div>
          <EntryTable
            entries={rows}
            shown={find.shown}
            columns={[
              { label: "Holds", cell: ({ held }) => held.length, strong: true },
              {
                label: membersHead,
                cell: ({ held }) => held.join(", ") || "-",
              },
            ]}
            picked={picked}
            onPick={setPicked}
          />
        </>
      }
      entry={<MembersEntry {...props} picked={picked} onPick={setPicked} />}
    />
  );
}

function MembersEntry({
  codeplug,
  models,
  modelId,
  list,
  onSave,
  picked,
  onPick,
}: MembersProps & { picked: number; onPick: (index: number) => void }) {
  const [, membersHead] = HEADS[list];
  const name = entryNames(codeplug, list)[picked];
  const own = models.find((model) => model.id === modelId);
  const zone = list === "zones" ? codeplug.zones?.[picked] : undefined;
  const scan = list === "scan_lists" ? codeplug.scan_lists?.[picked] : undefined;
  if (name === undefined) {
    return null;
  }
  return (
    <>
      <EntryName
        name={name}
        onRename={(text) => {
          const next = renamed(codeplug, models, list, picked, text);
          if (next !== null) {
            onSave(next);
          }
        }}
        onRemove={() => {
          onSave(removed(codeplug, models, list, picked));
          onPick(Math.max(0, picked - 1));
        }}
      />
      <section className="border-b border-line p-3" aria-label={membersHead}>
        <h4 className="mb-2 text-xs font-semibold text-ink">{membersHead}</h4>
        <NameList
          label={membersHead}
          names={members(codeplug, list, picked)}
          options={entryNames(codeplug, list === "group_lists" ? "contacts" : "channels")}
          onChange={(next) => onSave(withMembers(codeplug, list, picked, next))}
        />
      </section>
      {zone !== undefined && (
        <ZoneFields
          zone={zone}
          hides={zone.hidden != null || own?.limits.features.hidden_zones === true}
          onChange={(change) =>
            onSave({ ...codeplug, zones: withEntry(codeplug.zones, picked, change) })
          }
        />
      )}
      {scan !== undefined && (
        <ScanFields
          scan={scan}
          onChange={(change) =>
            onSave({ ...codeplug, scan_lists: withEntry(codeplug.scan_lists, picked, change) })
          }
        />
      )}
    </>
  );
}

function ZoneFields({
  zone,
  hides,
  onChange,
}: {
  zone: CodeplugZone;
  hides: boolean;
  onChange: (change: Partial<CodeplugZone>) => void;
}) {
  return (
    <FieldGroup name="Start and display">
      {(["current_a", "current_b"] as const).map((field) => {
        const label = field === "current_a" ? "A stands on" : "B stands on";
        const name = zone[field];
        return (
          <Labelled key={field} name={label}>
            <SearchableSelect
              label={label}
              className="w-full"
              value={name == null ? OFF : `${NAMED}${name}`}
              options={[
                { value: OFF, label: AS_ON_RADIO },
                ...zoneChannels(zone).map((entry) => ({ value: `${NAMED}${entry}`, label: entry })),
              ]}
              onChange={(next) =>
                onChange({ [field]: next.startsWith(NAMED) ? next.slice(NAMED.length) : null })
              }
            />
          </Labelled>
        );
      })}
      {hides && (
        <Labelled name="Hidden">
          <Select
            label="Hidden"
            className="w-full"
            value={zone.hidden == null ? "" : zone.hidden ? "on" : OFF}
            options={[
              { value: "", label: AS_ON_RADIO },
              { value: OFF, label: "Off" },
              { value: "on", label: "On" },
            ]}
            onChange={(next) => onChange({ hidden: next === "" ? null : next === "on" })}
          />
        </Labelled>
      )}
    </FieldGroup>
  );
}

function ScanFields({
  scan,
  onChange,
}: {
  scan: CodeplugScanList;
  onChange: (change: Partial<CodeplugScanList>) => void;
}) {
  return (
    <FieldGroup name="Scanning">
      {(["primary", "secondary"] as const).map((field) => {
        const label = field === "primary" ? "Priority 1" : "Priority 2";
        const target = scan[field];
        return (
          <Labelled key={field} name={label}>
            <SearchableSelect
              label={label}
              className="w-full"
              value={
                target?.target === "channel" ? `${NAMED}${target.name}` : (target?.target ?? OFF)
              }
              options={[
                { value: OFF, label: "Off" },
                { value: SELECTED, label: "Selected" },
                ...(scan.channels ?? []).map((name) => ({ value: `${NAMED}${name}`, label: name })),
              ]}
              onChange={(next) =>
                onChange({
                  [field]: next.startsWith(NAMED)
                    ? { target: "channel", name: next.slice(NAMED.length) }
                    : next === SELECTED
                      ? { target: "selected" }
                      : null,
                })
              }
            />
          </Labelled>
        );
      })}
      <Labelled name="Talk on">
        <Select
          label="Talk on"
          className="w-full"
          value={scan.revert ?? "selected"}
          options={REVERTS}
          onChange={(revert) => onChange({ revert })}
        />
      </Labelled>
      {(["dwell_ms", "hang_ms"] as const).map((field) => {
        const label = field === "dwell_ms" ? "Dwell ms" : "Hang ms";
        return (
          <Labelled key={field} name={label}>
            <CommitField
              label={label}
              className="w-full"
              value={scan[field] == null ? "" : String(scan[field])}
              onCommit={(text) => {
                const ms = parseWhole(text, 0, MAX_SCAN_MS);
                if (ms !== null || text.trim() === "") {
                  onChange({ [field]: ms });
                }
              }}
            />
          </Labelled>
        );
      })}
    </FieldGroup>
  );
}

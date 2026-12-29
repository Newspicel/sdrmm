import type {
  Codeplug,
  CodeplugChannel,
  CodeplugScanList,
  RadioModelDescriptor,
  RadioSettingField,
  RadioSettings,
  RadioSettingValue,
} from "../../lib/types";
import { type ExtraList, extraFields, type SettingValues, withValue } from "./settings";

export type EntryList =
  "channels" | "contacts" | "group_lists" | "keys" | "radio_ids" | "scan_lists" | "zones";

/** What an entry is called from now on, or null once it is gone. */
type Link = (name: string) => string | null;

type DmrLink = "contact" | "group_list" | "key" | "radio_id";

const DMR_LINKS: Partial<Record<EntryList, DmrLink>> = {
  contacts: "contact",
  group_lists: "group_list",
  keys: "key",
  radio_ids: "radio_id",
};

const follow = (link: Link, name: string | null | undefined) => (name == null ? name : link(name));

const followAll = (link: Link, names: readonly string[] | undefined) =>
  (names ?? []).flatMap((name) => link(name) ?? []);

function scanTarget(link: Link, target: CodeplugScanList["primary"]): CodeplugScanList["primary"] {
  if (target?.target !== "channel") {
    return target;
  }
  const name = link(target.name);
  return name === null ? null : { ...target, name };
}

function channelLinks(channel: CodeplugChannel, list: EntryList, link: Link): CodeplugChannel {
  if (list === "scan_lists") {
    return { ...channel, scan_list: follow(link, channel.scan_list) };
  }
  const id = DMR_LINKS[list];
  return id === undefined || channel.mode !== "dmr"
    ? channel
    : { ...channel, [id]: follow(link, channel[id]) };
}

function valueLinks(
  values: SettingValues,
  fields: readonly RadioSettingField[],
  list: EntryList,
  link: Link,
): SettingValues {
  return fields.reduce<SettingValues>((next, { id, kind }) => {
    const name = next[id];
    if (kind.type !== "entry" || kind.list !== list || typeof name !== "string") {
      return next;
    }
    return withValue<RadioSettingValue>(next, id, link(name) ?? kind.others[0]?.value);
  }, values);
}

function settingLinks(
  settings: RadioSettings,
  { settings: schema }: RadioModelDescriptor,
  list: EntryList,
  link: Link,
): RadioSettings {
  const columns = new Map(
    schema.sections.flatMap((section) => section.tables).map((table) => [table.id, table.columns]),
  );
  const extras = (of: ExtraList) =>
    Object.fromEntries(
      Object.entries(settings[of] ?? {}).flatMap(([entry, values]) => {
        const name = list === of ? link(entry) : entry;
        return name === null
          ? []
          : [[name, valueLinks(values, extraFields(schema, of), list, link)] as const];
      }),
    );
  return {
    values: valueLinks(
      settings.values ?? {},
      schema.sections.flatMap((section) => section.fields),
      list,
      link,
    ),
    tables: Object.fromEntries(
      Object.entries(settings.tables ?? {}).map(([id, rows]) => [
        id,
        rows.map((row) => valueLinks(row, columns.get(id) ?? [], list, link)),
      ]),
    ),
    channels: extras("channels"),
    contacts: extras("contacts"),
  };
}

/** Lets everything that names an entry of `list` follow it, in each radio's settings too. */
function relink(
  codeplug: Codeplug,
  models: readonly RadioModelDescriptor[],
  list: EntryList,
  link: Link,
): Codeplug {
  const next: Codeplug = {
    ...codeplug,
    channels: (codeplug.channels ?? []).map((channel) => channelLinks(channel, list, link)),
    radio_settings: Object.fromEntries(
      Object.entries(codeplug.radio_settings ?? {}).map(([id, settings]) => {
        const model = models.find((entry) => entry.id === id);
        return [id, model === undefined ? settings : settingLinks(settings, model, list, link)];
      }),
    ),
  };
  if (list === "radio_ids") {
    const { settings } = codeplug;
    next.settings = { ...settings, default_radio_id: follow(link, settings?.default_radio_id) };
  }
  if (list === "contacts") {
    next.group_lists = (codeplug.group_lists ?? []).map((group) => ({
      ...group,
      contacts: followAll(link, group.contacts),
    }));
  }
  if (list === "channels") {
    next.zones = (codeplug.zones ?? []).map((zone) => ({
      ...zone,
      channels_a: followAll(link, zone.channels_a),
      channels_b: followAll(link, zone.channels_b),
      current_a: follow(link, zone.current_a),
      current_b: follow(link, zone.current_b),
    }));
    next.scan_lists = (codeplug.scan_lists ?? []).map((scan) => ({
      ...scan,
      channels: followAll(link, scan.channels),
      primary: scanTarget(link, scan.primary),
      secondary: scanTarget(link, scan.secondary),
    }));
  }
  return next;
}

export function entryNames(codeplug: Codeplug, list: EntryList): string[] {
  return (codeplug[list] ?? []).map((entry) => entry.name);
}

/** Null when the name is empty or taken. */
export function renamed(
  codeplug: Codeplug,
  models: readonly RadioModelDescriptor[],
  list: EntryList,
  index: number,
  text: string,
): Codeplug | null {
  const to = text.trim();
  const names = entryNames(codeplug, list);
  const from = names[index];
  if (from === undefined || to === "" || names.includes(to)) {
    return null;
  }
  const next = relink(codeplug, models, list, (name) => (name === from ? to : name));
  const entries = (next[list] ?? []).map((entry, at) =>
    at === index ? { ...entry, name: to } : entry,
  );
  return { ...next, [list]: entries };
}

export function removed(
  codeplug: Codeplug,
  models: readonly RadioModelDescriptor[],
  list: EntryList,
  index: number,
): Codeplug {
  const gone = entryNames(codeplug, list)[index];
  const next = relink(codeplug, models, list, (name) => (name === gone ? null : name));
  return { ...next, [list]: (next[list] ?? []).filter((_, at) => at !== index) };
}

/** A copy of the entry at `index` right after it, with what each radio adds to a channel. */
export function copiedChannel(codeplug: Codeplug, index: number, name: string): Codeplug {
  const channels = codeplug.channels ?? [];
  const from = channels[index];
  if (from === undefined) {
    return {
      ...codeplug,
      channels: [...channels, { name, rx_hz: 446_006_250, tx_hz: 446_006_250, mode: "fm" }],
    };
  }
  const radios = Object.entries(codeplug.radio_settings ?? {}).map(([id, settings]) => {
    const extras = settings.channels?.[from.name];
    const held = extras === undefined ? {} : { [name]: extras };
    return [id, { ...settings, channels: { ...settings.channels, ...held } }] as const;
  });
  return {
    ...codeplug,
    channels: channels.toSpliced(index + 1, 0, { ...from, name }),
    radio_settings: Object.fromEntries(radios),
  };
}

/** The channel in another mode, with what both modes have. */
export function inMode(channel: CodeplugChannel, mode: "fm" | "dmr"): CodeplugChannel {
  const { name, rx_hz, tx_hz, power, rx_only, timeout_s, scan_list } = channel;
  const shared = { name, rx_hz, tx_hz, power, rx_only, timeout_s, scan_list };
  return mode === "dmr"
    ? { ...shared, mode, color_code: 1, time_slot: "one" }
    : { ...shared, mode, bandwidth: "narrow" };
}

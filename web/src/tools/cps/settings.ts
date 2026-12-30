import type {
  Codeplug,
  RadioModelDescriptor,
  RadioSettingField,
  RadioSettingList,
  RadioSettingSection,
  RadioSettings,
  RadioSettingsSchema,
  RadioSettingTable,
  RadioSettingValue,
} from "../../lib/types";
import { formatMhz } from "./cps";

export type SettingValues = Record<string, RadioSettingValue>;

const NAME = "name";

/** What a setting can point at: the codeplug's lists and the tables of the same radio. */
export interface Sources {
  lists: Record<RadioSettingList, string[]>;
  tables: Record<string, SettingValues[]>;
}

const namesOf = (entries: readonly { name: string }[] | undefined) =>
  (entries ?? []).map((entry) => entry.name);

export function sources(codeplug: Codeplug, settings: RadioSettings): Sources {
  return {
    lists: {
      channels: namesOf(codeplug.channels),
      contacts: namesOf(codeplug.contacts),
      zones: namesOf(codeplug.zones),
      scan_lists: namesOf(codeplug.scan_lists),
    },
    tables: settings.tables ?? {},
  };
}

export function rowNames(rows: readonly SettingValues[] | undefined): string[] {
  return (rows ?? []).flatMap((row) => (typeof row[NAME] === "string" ? [row[NAME]] : []));
}

/** The models whose settings a codeplug can hold, its own first. */
export function settingModels(
  models: readonly RadioModelDescriptor[],
  codeplug: Codeplug,
  own: string | null | undefined,
): RadioModelDescriptor[] {
  const held = codeplug.radio_settings ?? {};
  const rank = (model: RadioModelDescriptor) => (model.id === own ? 0 : model.id in held ? 1 : 2);
  return models
    .filter((model) => model.settings.sections.length > 0)
    .toSorted((a, b) => rank(a) - rank(b));
}

export function withSettings(
  codeplug: Codeplug,
  model: string,
  change: Partial<RadioSettings>,
): Codeplug {
  const settings = { ...codeplug.radio_settings?.[model], ...change };
  return { ...codeplug, radio_settings: { ...codeplug.radio_settings, [model]: settings } };
}

/** `undefined` leaves the setting to the radio. */
export function withValue<T>(
  values: Record<string, T> | undefined,
  id: string,
  value: T | undefined,
): Record<string, T> {
  const { [id]: _, ...rest } = values ?? {};
  return value === undefined ? rest : { ...rest, [id]: value };
}

/** The entries a radio can keep something more about. */
export type ExtraList = "channels" | "contacts";

export function extraFields(schema: RadioSettingsSchema, list: ExtraList): RadioSettingField[] {
  return (list === "channels" ? schema.channel : schema.contact) ?? [];
}

export function withExtra(
  codeplug: Codeplug,
  model: string,
  [list, name]: readonly [ExtraList, string],
  id: string,
  value: RadioSettingValue | undefined,
): Codeplug {
  const held = codeplug.radio_settings?.[model]?.[list];
  const values = withValue(held?.[name], id, value);
  return withSettings(codeplug, model, { [list]: { ...held, [name]: values } });
}

const without = <T>(
  held: Record<string, T> | undefined,
  ids: readonly { id: string }[],
): Record<string, T> =>
  ids.reduce<Record<string, T>>((rest, { id }) => withValue(rest, id, undefined), held ?? {});

/** Leaves a whole section to the radio. */
export function withoutSection(
  settings: RadioSettings,
  section: RadioSettingSection,
): RadioSettings {
  return {
    ...settings,
    values: without(settings.values, section.fields),
    tables: without(settings.tables, section.tables),
  };
}

/** How many settings and tables of a section are not left to the radio. */
export function heldCount(settings: RadioSettings, section: RadioSettingSection): number {
  const values = section.fields.filter(({ id }) => settings.values?.[id] !== undefined);
  const tables = section.tables.filter(({ id }) => settings.tables?.[id] !== undefined);
  return values.length + tables.length;
}

export function sectionIsHeld(settings: RadioSettings, section: RadioSettingSection): boolean {
  return heldCount(settings, section) > 0;
}

function pointsInto(field: RadioSettingField, table: string): boolean {
  return field.kind.type === "rows" && field.kind.table === table;
}

/** Whether anything names the rows of this table, which then need names of their own. */
export function isNamedElsewhere(schema: RadioSettingsSchema, table: string): boolean {
  const { sections } = schema;
  return [
    ...sections.flatMap((section) => section.fields),
    ...sections.flatMap((section) => section.tables).flatMap((other) => other.columns),
    ...extraFields(schema, "channels"),
    ...extraFields(schema, "contacts"),
  ].some((field) => pointsInto(field, table));
}

/** Values whose picks out of `table` go by the new names, null for a row that is gone. */
function followRows(
  values: SettingValues,
  fields: readonly RadioSettingField[],
  table: string,
  renamed: (name: string) => string | null,
): SettingValues {
  return fields
    .filter((field) => pointsInto(field, table))
    .reduce<SettingValues>((next, { id }) => {
      const names = next[id];
      return Array.isArray(names)
        ? { ...next, [id]: names.flatMap((name) => renamed(name) ?? []) }
        : next;
    }, values);
}

const mapped = <T, U>(held: Record<string, T> | undefined, change: (value: T, id: string) => U) =>
  Object.fromEntries(Object.entries(held ?? {}).map(([id, value]) => [id, change(value, id)]));

/** Changes a table's rows; `renamed` tells everything that names them what a row is now called. */
export function withRows(
  settings: RadioSettings,
  schema: RadioSettingsSchema,
  table: string,
  rows: SettingValues[],
  renamed: (name: string) => string | null = (name) => name,
): RadioSettings {
  const next: RadioSettings = { ...settings, tables: { ...settings.tables, [table]: rows } };
  if (!isNamedElsewhere(schema, table)) {
    return next;
  }
  const follow = (values: SettingValues, fields: readonly RadioSettingField[]) =>
    followRows(values, fields, table, renamed);
  const columns = new Map(
    schema.sections.flatMap((section) => section.tables).map((other) => [other.id, other.columns]),
  );
  next.values = follow(
    settings.values ?? {},
    schema.sections.flatMap((section) => section.fields),
  );
  next.tables = mapped(next.tables, (held, id) =>
    held.map((row) => follow(row, columns.get(id) ?? [])),
  );
  for (const list of ["channels", "contacts"] as const) {
    if (settings[list] !== undefined) {
      next[list] = mapped(settings[list], (values) => follow(values, extraFields(schema, list)));
    }
  }
  return next;
}

export function withCell(
  settings: RadioSettings,
  schema: RadioSettingsSchema,
  table: string,
  index: number,
  id: string,
  value: RadioSettingValue | undefined,
): RadioSettings | null {
  const rows = settings.tables?.[table] ?? [];
  const old = rows[index]?.[id];
  const next = rows.map((row, at) => (at === index ? withValue(row, id, value) : row));
  if (id !== NAME || !isNamedElsewhere(schema, table)) {
    return withRows(settings, schema, table, next);
  }
  if (typeof value !== "string" || value === "" || rowNames(rows).includes(value)) {
    return null;
  }
  return withRows(settings, schema, table, next, (name) => (name === old ? value : name));
}

export function withoutRow(
  settings: RadioSettings,
  schema: RadioSettingsSchema,
  table: string,
  index: number,
): RadioSettings {
  const rows = settings.tables?.[table] ?? [];
  const gone = rows[index]?.[NAME];
  return withRows(
    settings,
    schema,
    table,
    rows.filter((_, at) => at !== index),
    (name) => (name === gone ? null : name),
  );
}

/** The first name of the form "Base 2" that nothing has yet, cut to fit. */
export function freeName(base: string, taken: readonly string[], maxLen = 16): string {
  for (let count = 1; ; count += 1) {
    const tail = count === 1 ? "" : ` ${count}`;
    const name = `${base.slice(0, Math.max(0, maxLen - tail.length))}${tail}`;
    if (!taken.includes(name)) {
      return name;
    }
  }
}

function firstValue(
  field: RadioSettingField,
  taken: readonly string[],
): RadioSettingValue | undefined {
  const { kind } = field;
  switch (kind.type) {
    case "choice":
      return kind.options[0]?.value;
    case "number":
    case "level":
      return kind.min;
    case "frequency":
      return 0;
    case "entry":
      return kind.others[0]?.value;
    case "rows":
      return [];
    case "text":
      return field.id === NAME && !kind.characters ? freeName("New", taken, kind.max_len) : "";
  }
}

export function newRow(table: RadioSettingTable, rows: readonly SettingValues[]): SettingValues {
  const taken = rowNames(rows);
  return table.columns.reduce<SettingValues>(
    (row, column) => withValue(row, column.id, firstValue(column, taken)),
    {},
  );
}

function formatScaled(value: number, decimals: number): string {
  return (value / 10 ** decimals).toFixed(decimals);
}

/** A value as its field shows it for typing. */
export function fieldText(field: RadioSettingField, value: RadioSettingValue | undefined): string {
  if (typeof value !== "number") {
    return typeof value === "string" ? value : "";
  }
  if (field.kind.type === "frequency") {
    return value === 0 ? "0" : formatMhz(value);
  }
  return field.kind.type === "number" ? formatScaled(value, field.kind.decimals) : String(value);
}

/** What was typed as a value, or null when the setting does not take it. */
export function parseSetting(field: RadioSettingField, text: string): number | string | null {
  const { kind } = field;
  if (kind.type === "text") {
    const fits =
      text.length <= kind.max_len &&
      (!kind.characters || Array.from(text).every((letter) => kind.characters?.includes(letter)));
    return fits ? text : null;
  }
  const number = Number(text.trim().replace(",", "."));
  if (text.trim() === "" || !Number.isFinite(number)) {
    return null;
  }
  if (kind.type === "frequency") {
    return number >= 0 ? Math.round(number * 1_000_000) : null;
  }
  if (kind.type !== "number") {
    return null;
  }
  const whole = Math.round(number * 10 ** kind.decimals);
  const inRange = whole >= kind.min && whole <= kind.max;
  return inRange && (whole - kind.min) % kind.step === 0 ? whole : null;
}

export function valueText(field: RadioSettingField, value: RadioSettingValue | undefined): string {
  const { kind } = field;
  if (value === undefined) {
    return "–";
  }
  if (Array.isArray(value)) {
    return value.length === 0 ? "-" : `${value.length} · ${value.join(", ")}`;
  }
  if (kind.type === "choice" || kind.type === "entry") {
    const options = kind.type === "choice" ? kind.options : kind.others;
    return options.find((option) => option.value === value)?.label ?? String(value);
  }
  const unit = kind.type === "number" ? (kind.unit ?? "") : "";
  return `${fieldText(field, value)} ${unit}`.trimEnd();
}

export interface FoundField {
  section: RadioSettingSection;
  field: RadioSettingField;
}

export function findFields(sections: readonly RadioSettingSection[], text: string): FoundField[] {
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  return sections.flatMap((section) =>
    section.fields
      .filter((field) => {
        const where = `${section.label} ${field.label} ${field.help ?? ""}`.toLowerCase();
        return words.every((word) => where.includes(word));
      })
      .map((field) => ({ section, field })),
  );
}

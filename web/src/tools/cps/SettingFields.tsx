import { ArrowDown, ArrowUp, RotateCcw, X } from "lucide-react";
import { useState } from "react";
import { Button } from "../../components/BaseControls";
import { ICON_BTN_SM, LABEL } from "../../components/controls";
import { Icon } from "../../components/Icon";
import { SearchableSelect } from "../../components/SearchableSelect";
import { Select } from "../../components/Select";
import { SliderField } from "../../components/Slider";
import type { RadioSettingField, RadioSettingKind, RadioSettingValue } from "../../lib/types";
import { CommitField } from "./CommitField";
import { fieldText, parseSetting, rowNames, type Sources } from "./settings";

export const AS_ON_RADIO = "As on radio";

const UNSET = "";
const NUMBERED = "n:";
const NAMED = "t:";
const SEARCH_FROM = 20;

interface FieldProps {
  field: RadioSettingField;
  value: RadioSettingValue | undefined;
  sources: Sources;
  /** `undefined` leaves the setting to the radio. */
  onChange: (value: RadioSettingValue | undefined) => void;
}

/** One setting with its name above it, and the way back to what the radio has. */
export function SettingCell(props: FieldProps) {
  const { field, value, onChange } = props;
  const title = [field.help, field.personal ? "Stays with this radio, a group never shares it" : ""]
    .filter(Boolean)
    .join(". ");
  return (
    <div className="flex min-w-0 flex-col gap-1" title={title === "" ? undefined : title}>
      <div className="flex h-5 items-center justify-between gap-1">
        <span className={`${LABEL} min-w-0 truncate ${value === undefined ? "" : "text-ink"}`}>
          {field.label}
        </span>
        <Button
          type="button"
          className={`${ICON_BTN_SM} ${value === undefined ? "invisible" : ""}`}
          aria-label={`${field.label}: ${AS_ON_RADIO}`}
          title={AS_ON_RADIO}
          disabled={value === undefined}
          onClick={() => onChange(undefined)}
        >
          <Icon glyph={RotateCcw} size={12} />
        </Button>
      </div>
      <SettingControl {...props} />
    </div>
  );
}

function SettingControl({ field, value, sources, onChange }: FieldProps) {
  const { kind } = field;
  switch (kind.type) {
    case "choice":
    case "entry":
      return <PickField field={field} value={value} sources={sources} onChange={onChange} />;
    case "level":
      return <LevelField label={field.label} kind={kind} value={value} onChange={onChange} />;
    case "rows":
      return kind.max === 1 ? (
        <RowField label={field.label} table={kind.table} value={value} {...{ sources, onChange }} />
      ) : (
        <NameList
          label={field.label}
          names={Array.isArray(value) ? value : []}
          options={rowNames(sources.tables[kind.table])}
          max={kind.max}
          onChange={onChange}
        />
      );
    default:
      return (
        <CommitField
          label={field.label}
          className="w-full"
          value={fieldText(field, value)}
          placeholder={value === undefined ? AS_ON_RADIO : undefined}
          onCommit={(text) => {
            const next = parseSetting(field, text);
            if (next !== null) {
              onChange(next);
            }
          }}
        />
      );
  }
}

function pickOptions(kind: RadioSettingKind, sources: Sources) {
  const numbered = kind.type === "choice" ? kind.options : kind.type === "entry" ? kind.others : [];
  const named = kind.type === "entry" ? sources.lists[kind.list] : [];
  return [
    ...numbered.map((option) => ({ value: `${NUMBERED}${option.value}`, label: option.label })),
    ...named.map((name) => ({ value: `${NAMED}${name}`, label: name })),
  ];
}

function PickField({ field, value, sources, onChange }: FieldProps) {
  const options = pickOptions(field.kind, sources);
  const picked =
    value === undefined ? UNSET : `${typeof value === "number" ? NUMBERED : NAMED}${String(value)}`;
  const known = options.some((option) => option.value === picked);
  const shown = known
    ? options
    : [{ value: picked, label: value === undefined ? AS_ON_RADIO : String(value) }, ...options];
  const Picker = options.length > SEARCH_FROM ? SearchableSelect : Select;
  return (
    <Picker
      label={field.label}
      className="w-full"
      value={picked}
      options={shown}
      onChange={(next) => {
        if (next.startsWith(NUMBERED)) {
          onChange(Number(next.slice(NUMBERED.length)));
        } else if (next.startsWith(NAMED)) {
          onChange(next.slice(NAMED.length));
        }
      }}
    />
  );
}

/** One row of a table, or none. */
function RowField({
  label,
  table,
  value,
  sources,
  onChange,
}: Omit<FieldProps, "field"> & { label: string; table: string }) {
  const picked = Array.isArray(value) ? `${NAMED}${value[0] ?? ""}` : UNSET;
  const names = rowNames(sources.tables[table]);
  return (
    <SearchableSelect
      label={label}
      className="w-full"
      value={picked}
      options={[
        ...(value === undefined ? [{ value: UNSET, label: AS_ON_RADIO }] : []),
        { value: NAMED, label: "None" },
        ...names.map((name) => ({ value: `${NAMED}${name}`, label: name })),
      ]}
      onChange={(next) => {
        if (next.startsWith(NAMED)) {
          const name = next.slice(NAMED.length);
          onChange(name === "" ? [] : [name]);
        }
      }}
    />
  );
}

function LevelField({
  label,
  kind,
  value,
  onChange,
}: {
  label: string;
  kind: RadioSettingKind & { type: "level" };
  value: RadioSettingValue | undefined;
  onChange: (value: number) => void;
}) {
  const [draft, setDraft] = useState<number | null>(null);
  const held = typeof value === "number" ? value : undefined;
  const shown = draft ?? held;
  return (
    <div className="flex">
      <SliderField
        label={label}
        min={kind.min}
        max={kind.max}
        step={1}
        value={shown ?? kind.min}
        readout={shown ?? "–"}
        onChange={setDraft}
        onCommit={(next) => {
          setDraft(null);
          onChange(next);
        }}
      />
    </div>
  );
}

/** Names in the order the radio goes through them. */
export function NameList({
  label,
  names,
  options,
  max,
  onChange,
}: {
  label: string;
  names: readonly string[];
  options: readonly string[];
  max?: number;
  onChange: (names: string[]) => void;
}) {
  const held = new Set(names);
  const free = options.filter((name) => !held.has(name));
  const full = max !== undefined && names.length >= max;
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <SearchableSelect
        label={`Add to ${label}`}
        className="w-full"
        value={UNSET}
        disabled={full || free.length === 0}
        options={[
          { value: UNSET, label: full ? "Full" : "Add…", disabled: true },
          ...free.map((name) => ({ value: name, label: name })),
        ]}
        onChange={(name) => onChange([...names, name])}
      />
      <ul
        className="max-h-72 overflow-auto rounded-control border border-line empty:hidden"
        aria-label={label}
      >
        {names.map((name, index) => (
          <li key={name} className="flex items-center gap-1 pl-2 font-mono text-xs text-ink">
            <span className="min-w-0 flex-1 truncate">{name}</span>
            <Button
              type="button"
              className={ICON_BTN_SM}
              aria-label={`Move ${name} up`}
              disabled={index === 0}
              onClick={() => onChange(names.toSpliced(index, 1).toSpliced(index - 1, 0, name))}
            >
              <Icon glyph={ArrowUp} size={12} />
            </Button>
            <Button
              type="button"
              className={ICON_BTN_SM}
              aria-label={`Move ${name} down`}
              disabled={index === names.length - 1}
              onClick={() => onChange(names.toSpliced(index, 1).toSpliced(index + 1, 0, name))}
            >
              <Icon glyph={ArrowDown} size={12} />
            </Button>
            <Button
              type="button"
              className={ICON_BTN_SM}
              aria-label={`Take ${name} out`}
              onClick={() => onChange(names.toSpliced(index, 1))}
            >
              <Icon glyph={X} size={12} />
            </Button>
          </li>
        ))}
      </ul>
    </div>
  );
}

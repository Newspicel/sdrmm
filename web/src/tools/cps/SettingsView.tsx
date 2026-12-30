import { useState } from "react";
import { Button, Input } from "../../components/BaseControls";
import { ConfirmButton } from "../../components/ConfirmButton";
import { BTN, FIELD, listItem, TABLE_CELL, TABLE_HEAD } from "../../components/controls";
import { Select } from "../../components/Select";
import type {
  Codeplug,
  RadioModelDescriptor,
  RadioSettingField,
  RadioSettingSection,
  RadioSettings,
  RadioSettingsSchema,
  RadioSettingTable,
  RadioSettingValue,
} from "../../lib/types";
import { modelLabel } from "./cps";
import { Labelled } from "./Inspector";
import { AS_ON_RADIO, SettingCell } from "./SettingFields";
import {
  findFields,
  heldCount,
  newRow,
  type Sources,
  sectionIsHeld,
  settingModels,
  sources,
  valueText,
  withCell,
  withoutRow,
  withoutSection,
  withRows,
  withSettings,
  withValue,
} from "./settings";

const HEADING = "text-sm font-semibold text-ink";
const GRID = "grid grid-cols-[repeat(auto-fill,minmax(12rem,1fr))] items-start gap-x-4 gap-y-3";

/** Everything a radio can be set to, laid out from what its driver says it has. */
export function SettingsView({
  codeplug,
  models,
  modelId,
  onSave,
}: {
  codeplug: Codeplug;
  models: readonly RadioModelDescriptor[];
  modelId: string | null | undefined;
  onSave: (codeplug: Codeplug) => void;
}) {
  const offered = settingModels(models, codeplug, modelId);
  const [picked, setPicked] = useState("");
  const [sectionId, setSectionId] = useState("");
  const [search, setSearch] = useState("");
  const model = offered.find((entry) => entry.id === picked) ?? offered[0];
  if (model === undefined) {
    return null;
  }
  const schema = model.settings;
  const { sections } = schema;
  const section = sections.find((entry) => entry.id === sectionId) ?? sections[0];
  const settings = codeplug.radio_settings?.[model.id] ?? {};
  const save = (next: RadioSettings) => onSave(withSettings(codeplug, model.id, next));
  return (
    <div className="flex min-h-0 flex-1">
      <nav
        className="flex w-56 shrink-0 flex-col gap-2 border-r border-line p-3"
        aria-label="Setting sections"
      >
        <Labelled name="Radio">
          <Select
            label="Settings of"
            className="w-full"
            value={model.id}
            options={offered.map((entry) => ({ value: entry.id, label: modelLabel(entry) }))}
            onChange={setPicked}
          />
        </Labelled>
        <Input
          className={`${FIELD} w-full`}
          type="search"
          aria-label="Find a setting"
          placeholder="Find a setting"
          value={search}
          onChange={(event) => setSearch(event.target.value)}
        />
        <div className="min-h-0 flex-1 overflow-auto">
          {sections.map((entry) => (
            <Button
              key={entry.id}
              type="button"
              aria-label={entry.label}
              aria-pressed={entry === section && search.trim() === ""}
              className={`${listItem(entry === section && search.trim() === "", false)} hover:text-ink`}
              onClick={() => {
                setSectionId(entry.id);
                setSearch("");
              }}
            >
              <span className="min-w-0 flex-1 truncate text-left">{entry.label}</span>
              <Held count={heldCount(settings, entry)} />
            </Button>
          ))}
        </div>
      </nav>
      <div className="flex min-h-0 min-w-0 flex-1 flex-col gap-5 overflow-auto p-4">
        {search.trim() !== "" ? (
          <Found
            schema={schema}
            search={search}
            settings={settings}
            from={sources(codeplug, settings)}
            onSave={save}
          />
        ) : (
          section !== undefined && (
            <Section
              key={`${model.id} ${section.id}`}
              schema={schema}
              section={section}
              settings={settings}
              from={sources(codeplug, settings)}
              onSave={save}
            />
          )
        )}
      </div>
    </div>
  );
}

/** How many settings of a section are set here, the rest being the radio's. */
function Held({ count }: { count: number }) {
  return (
    <span
      className={`font-mono text-2xs ${count === 0 ? "text-ink-faint" : "text-accent"}`}
      title="Set here"
    >
      {count}
    </span>
  );
}

interface PartProps {
  schema: RadioSettingsSchema;
  settings: RadioSettings;
  from: Sources;
  onSave: (settings: RadioSettings) => void;
}

function Found({ schema, search, settings, from, onSave }: PartProps & { search: string }) {
  const { sections } = schema;
  const found = findFields(sections, search);
  const within = sections.filter((section) => found.some((entry) => entry.section === section));
  return within.map((section) => (
    <div key={section.id} className="flex flex-col gap-2">
      <h4 className={HEADING}>{section.label}</h4>
      <Fields
        fields={found.filter((entry) => entry.section === section).map((entry) => entry.field)}
        settings={settings}
        from={from}
        onSave={onSave}
      />
    </div>
  ));
}

function Fields({
  fields,
  settings,
  from,
  onSave,
}: Omit<PartProps, "schema"> & { fields: readonly RadioSettingField[] }) {
  return (
    <div className={GRID}>
      {fields.map((field) => (
        <SettingCell
          key={field.id}
          field={field}
          value={settings.values?.[field.id]}
          sources={from}
          onChange={(value) =>
            onSave({ ...settings, values: withValue(settings.values, field.id, value) })
          }
        />
      ))}
    </div>
  );
}

function Section(props: PartProps & { section: RadioSettingSection }) {
  const { section, settings, onSave } = props;
  return (
    <>
      <div className="flex items-center justify-between gap-2">
        <h4 className={HEADING}>{section.label}</h4>
        <ConfirmButton
          label={AS_ON_RADIO}
          size="md"
          title="A write then leaves this whole section as each radio has it"
          disabled={!sectionIsHeld(settings, section)}
          onConfirm={() => onSave(withoutSection(settings, section))}
        />
      </div>
      {section.fields.length > 0 && <Fields {...props} fields={section.fields} />}
      {section.tables.map((table) => (
        <Table key={table.id} {...props} table={table} />
      ))}
    </>
  );
}

function Table({
  schema,
  settings,
  from,
  onSave,
  table,
}: PartProps & { table: RadioSettingTable }) {
  const [picked, setPicked] = useState(0);
  const held = settings.tables?.[table.id];
  const fixed = table.rows ?? [];
  const rows = held ?? [];
  const put = (next: typeof rows) => onSave(withRows(settings, schema, table.id, next));
  const row = rows[picked];
  const setCell = (id: string, value: RadioSettingValue | undefined) => {
    const next = withCell(settings, schema, table.id, picked, id, value);
    if (next !== null) {
      onSave(next);
    }
  };
  return (
    <section className="flex flex-col gap-2" aria-label={table.label}>
      <div className="flex flex-wrap items-center gap-2">
        <h5 className="text-xs font-semibold text-ink">{table.label}</h5>
        <span className="mr-auto font-mono text-2xs text-ink-faint">
          {held === undefined ? AS_ON_RADIO : `${rows.length} of ${table.max_rows}`}
        </span>
        {fixed.length === 0 && (
          <>
            <Button
              type="button"
              className={BTN}
              title={held === undefined ? "Replaces what the radio has here" : undefined}
              disabled={rows.length >= table.max_rows}
              onClick={() => {
                put([...rows, newRow(table, rows)]);
                setPicked(rows.length);
              }}
            >
              Add
            </Button>
            <ConfirmButton
              label="Remove"
              size="md"
              disabled={row === undefined}
              onConfirm={() => {
                onSave(withoutRow(settings, schema, table.id, picked));
                setPicked(Math.max(0, picked - 1));
              }}
            />
          </>
        )}
        {fixed.length > 0 && (
          <Button
            type="button"
            className={BTN}
            disabled={held !== undefined}
            onClick={() => put(fixed.map(() => ({})))}
          >
            Set here
          </Button>
        )}
        <ConfirmButton
          label={AS_ON_RADIO}
          size="md"
          disabled={held === undefined}
          onConfirm={() =>
            onSave({ ...settings, tables: withValue(settings.tables, table.id, undefined) })
          }
        />
      </div>
      {row !== undefined && (
        <div className={GRID}>
          {fixed[picked] !== undefined && (
            <span className="w-32 truncate pt-7 text-xs text-ink">{fixed[picked]}</span>
          )}
          {table.columns.map((column) => (
            <SettingCell
              key={`${picked} ${column.id}`}
              field={column}
              value={row[column.id]}
              sources={from}
              onChange={(value) => setCell(column.id, value)}
            />
          ))}
        </div>
      )}
      <div className="max-h-96 overflow-auto rounded-control border border-line">
        <table className="w-full border-collapse">
          <thead className="sticky top-0 bg-panel-3">
            <tr>
              <th className={TABLE_HEAD}>#</th>
              {table.columns.map((column) => (
                <th key={column.id} className={`${TABLE_HEAD} whitespace-nowrap`}>
                  {column.label}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((entry, index) => (
              <tr
                key={fixed[index] ?? index}
                className={`border-t border-line ${index === picked ? "bg-accent/15" : "hover:bg-panel-2"}`}
              >
                <td className={TABLE_CELL}>
                  <Button
                    type="button"
                    className="w-full whitespace-nowrap text-left text-ink"
                    onClick={() => setPicked(index)}
                  >
                    {fixed[index] ?? index + 1}
                  </Button>
                </td>
                {table.columns.map((column) => (
                  <td
                    key={column.id}
                    className={`${TABLE_CELL} max-w-64 truncate text-ink-dim`}
                    onClick={() => setPicked(index)}
                  >
                    {valueText(column, entry[column.id])}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

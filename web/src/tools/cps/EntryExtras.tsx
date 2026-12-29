import { useState } from "react";
import { Button } from "../../components/BaseControls";
import { BTN } from "../../components/controls";
import type { Codeplug, RadioModelDescriptor } from "../../lib/types";
import { modelLabel } from "./cps";
import { SettingCell } from "./SettingFields";
import { type ExtraList, extraFields, settingModels, sources, withExtra } from "./settings";

/** What only the radio keeps about a channel or contact, with the button that shows it. */
export function useEntryExtras({
  codeplug,
  models,
  modelId,
  entry,
  onSave,
}: {
  codeplug: Codeplug;
  models: readonly RadioModelDescriptor[];
  modelId: string | null | undefined;
  entry: readonly [ExtraList, string | undefined];
  onSave: (codeplug: Codeplug) => void;
}) {
  const [open, setOpen] = useState(false);
  const [list, name] = entry;
  const model = settingModels(models, codeplug, modelId)[0];
  const fields = model === undefined ? [] : extraFields(model.settings, list);
  if (model === undefined || name === undefined || fields.length === 0) {
    return { button: null, cells: null };
  }
  const settings = codeplug.radio_settings?.[model.id] ?? {};
  const button = (
    <Button
      type="button"
      className={BTN}
      aria-expanded={open}
      title={`What only the ${modelLabel(model)} has`}
      onClick={() => setOpen(!open)}
    >
      More
    </Button>
  );
  const cells = open && (
    <div className="flex max-h-64 shrink-0 flex-wrap items-start gap-x-4 gap-y-3 overflow-auto">
      {fields.map((field) => (
        <SettingCell
          key={`${name} ${field.id}`}
          field={field}
          value={settings[list]?.[name]?.[field.id]}
          sources={sources(codeplug, settings)}
          onChange={(value) => onSave(withExtra(codeplug, model.id, [list, name], field.id, value))}
        />
      ))}
    </div>
  );
  return { button, cells };
}

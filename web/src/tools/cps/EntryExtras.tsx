import { ChevronDown, ChevronRight } from "lucide-react";
import { useState } from "react";
import { Button } from "../../components/BaseControls";
import { Icon } from "../../components/Icon";
import type { Codeplug, RadioModelDescriptor } from "../../lib/types";
import { modelLabel } from "./cps";
import { SettingCell } from "./SettingFields";
import { type ExtraList, extraFields, settingModels, sources, withExtra } from "./settings";

/** What only the radio keeps about a channel or contact. */
export function EntryExtras({
  codeplug,
  models,
  modelId,
  entry,
  onSave,
}: {
  codeplug: Codeplug;
  models: readonly RadioModelDescriptor[];
  modelId: string | null | undefined;
  entry: readonly [ExtraList, string];
  onSave: (codeplug: Codeplug) => void;
}) {
  const [open, setOpen] = useState(false);
  const [list, name] = entry;
  const model = settingModels(models, codeplug, modelId)[0];
  const fields = model === undefined ? [] : extraFields(model.settings, list);
  if (model === undefined || fields.length === 0) {
    return null;
  }
  const settings = codeplug.radio_settings?.[model.id] ?? {};
  return (
    <section>
      <Button
        type="button"
        className="flex w-full items-center gap-1.5 p-3 text-left text-xs font-semibold text-ink hover:bg-panel-2"
        aria-expanded={open}
        title={`What only the ${modelLabel(model)} has`}
        onClick={() => setOpen(!open)}
      >
        <Icon glyph={open ? ChevronDown : ChevronRight} />
        More
      </Button>
      {open && (
        <div className="grid grid-cols-2 gap-x-2 gap-y-2.5 px-3 pb-3">
          {fields.map((field) => (
            <SettingCell
              key={`${name} ${field.id}`}
              field={field}
              value={settings[list]?.[name]?.[field.id]}
              sources={sources(codeplug, settings)}
              onChange={(value) =>
                onSave(withExtra(codeplug, model.id, [list, name], field.id, value))
              }
            />
          ))}
        </div>
      )}
    </section>
  );
}

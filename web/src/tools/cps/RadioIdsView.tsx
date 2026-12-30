import { useState } from "react";
import { Button, Input } from "../../components/BaseControls";
import { ConfirmButton } from "../../components/ConfirmButton";
import { BTN_SM, FIELD, TABLE_HEAD } from "../../components/controls";
import type { Codeplug, CodeplugRadioId, RadioModelDescriptor } from "../../lib/types";
import { CommitField } from "./CommitField";
import { MAX_DMR_ID, parseWhole } from "./edit";
import { entryNames, removed, renamed } from "./entries";
import { PickEntry, REMOVE_ICON } from "./Inspector";

const CELL = "px-2 py-1 align-middle font-mono text-xs tabular-nums";

export function RadioIdsView({
  codeplug,
  models,
  onSave,
}: {
  codeplug: Codeplug;
  models: readonly RadioModelDescriptor[];
  onSave: (codeplug: Codeplug) => void;
}) {
  const [name, setName] = useState("");
  const [text, setText] = useState("");
  const ids = codeplug.radio_ids ?? [];
  const names = entryNames(codeplug, "radio_ids");
  const number = parseWhole(text, 1, MAX_DMR_ID);
  const put = (radio_ids: CodeplugRadioId[]) => onSave({ ...codeplug, radio_ids });
  return (
    <div className="min-h-0 flex-1 overflow-auto">
      <div className="w-56 p-3">
        <PickEntry
          label="Default"
          value={codeplug.settings?.default_radio_id}
          names={names}
          onChange={(default_radio_id) =>
            onSave({ ...codeplug, settings: { ...codeplug.settings, default_radio_id } })
          }
        />
      </div>
      <table className="w-full max-w-xl border-collapse">
        <thead className="bg-panel-3">
          <tr>
            <th className={TABLE_HEAD}>Name</th>
            <th className={TABLE_HEAD}>DMR ID</th>
            <th className={TABLE_HEAD} />
          </tr>
        </thead>
        <tbody>
          {ids.map((id, index) => (
            <tr key={id.name} className="border-t border-line">
              <td className={CELL}>
                <CommitField
                  label={`Name of ${id.name}`}
                  className="w-36"
                  value={id.name}
                  onCommit={(next) => {
                    const changed = renamed(codeplug, models, "radio_ids", index, next);
                    if (changed !== null) {
                      onSave(changed);
                    }
                  }}
                />
              </td>
              <td className={CELL}>
                <CommitField
                  label={`DMR ID of ${id.name}`}
                  value={String(id.number)}
                  onCommit={(next) => {
                    const changed = parseWhole(next, 1, MAX_DMR_ID);
                    if (changed !== null) {
                      put(ids.with(index, { ...id, number: changed }));
                    }
                  }}
                />
              </td>
              <td className={CELL}>
                <ConfirmButton
                  label={`Remove ${id.name}`}
                  size="icon"
                  icon={REMOVE_ICON}
                  onConfirm={() => onSave(removed(codeplug, models, "radio_ids", index))}
                />
              </td>
            </tr>
          ))}
          <tr className="border-t border-line">
            <td className={CELL}>
              <Input
                className={`${FIELD} w-36`}
                aria-label="New radio ID name"
                placeholder="Name"
                value={name}
                onChange={(event) => setName(event.target.value)}
              />
            </td>
            <td className={CELL}>
              <Input
                className={`${FIELD} w-28`}
                aria-label="New DMR ID"
                placeholder="DMR ID"
                inputMode="numeric"
                value={text}
                onChange={(event) => setText(event.target.value)}
              />
            </td>
            <td className={CELL}>
              <Button
                type="button"
                className={BTN_SM}
                disabled={number === null || name.trim() === "" || names.includes(name.trim())}
                onClick={() => {
                  if (number !== null) {
                    put([...ids, { name: name.trim(), number }]);
                    setName("");
                    setText("");
                  }
                }}
              >
                Add
              </Button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  );
}

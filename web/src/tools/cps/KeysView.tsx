import { useState } from "react";
import { Button, Input } from "../../components/BaseControls";
import { ConfirmButton } from "../../components/ConfirmButton";
import { BTN_SM, FIELD, TABLE_HEAD } from "../../components/controls";
import { Select } from "../../components/Select";
import type { Codeplug, KeyKind, RadioModelDescriptor } from "../../lib/types";
import { CommitField } from "./CommitField";
import { KEY_KINDS, keyInUse, parseKey, parseWhole, withKey } from "./edit";
import { renamed } from "./entries";
import { REMOVE_ICON } from "./Inspector";

const MAX_KEY_ID = 255;
const CELL = "px-2 py-1 align-middle font-mono text-xs tabular-nums";

export function KeysView({
  codeplug,
  models,
  onSave,
}: {
  codeplug: Codeplug;
  models: readonly RadioModelDescriptor[];
  onSave: (codeplug: Codeplug) => void;
}) {
  const [shown, setShown] = useState(false);
  const keys = codeplug.keys ?? [];
  return (
    <div className="min-h-0 flex-1 overflow-auto">
      <table className="w-full max-w-4xl border-collapse">
        <thead className="sticky top-0 z-10 bg-panel-3">
          <tr>
            <th className={TABLE_HEAD}>Name</th>
            <th className={TABLE_HEAD}>Kind</th>
            <th className={TABLE_HEAD}>ID</th>
            <th className={TABLE_HEAD}>
              Key{" "}
              <Button type="button" className={BTN_SM} onClick={() => setShown(!shown)}>
                {shown ? "Hide" : "Show"}
              </Button>
            </th>
            <th className={TABLE_HEAD} />
          </tr>
        </thead>
        <tbody>
          {keys.map((key, index) => (
            <tr key={key.name} className="border-t border-line">
              <td className={CELL}>
                <CommitField
                  label={`Name of ${key.name}`}
                  value={key.name}
                  onCommit={(text) => {
                    const next = renamed(codeplug, models, "keys", index, text);
                    if (next !== null) {
                      onSave(next);
                    }
                  }}
                />
              </td>
              <td className={CELL}>{KEY_KINDS.find((kind) => kind.value === key.kind)?.label}</td>
              <td className={CELL}>
                <CommitField
                  label={`ID of ${key.name}`}
                  className="w-16"
                  value={String(key.id)}
                  onCommit={(text) => {
                    const id = parseWhole(text, 1, MAX_KEY_ID);
                    if (id !== null) {
                      onSave(withKey(codeplug, index, { id }));
                    }
                  }}
                />
              </td>
              <td className={CELL}>
                <CommitField
                  label={`Key of ${key.name}`}
                  className="w-full"
                  secret={!shown}
                  value={key.key}
                  onCommit={(text) => {
                    const hex = parseKey(text, key.kind ?? "arc4");
                    if (hex !== null) {
                      onSave(withKey(codeplug, index, { key: hex }));
                    }
                  }}
                />
              </td>
              <td className={CELL}>
                <ConfirmButton
                  label={`Remove ${key.name}`}
                  size="icon"
                  icon={REMOVE_ICON}
                  disabled={keyInUse(codeplug, key.name)}
                  title={keyInUse(codeplug, key.name) ? "A channel uses this key" : undefined}
                  onConfirm={() =>
                    onSave({ ...codeplug, keys: keys.filter((_, at) => at !== index) })
                  }
                />
              </td>
            </tr>
          ))}
          <AddKey codeplug={codeplug} shown={shown} onSave={onSave} />
        </tbody>
      </table>
    </div>
  );
}

function AddKey({
  codeplug,
  shown,
  onSave,
}: {
  codeplug: Codeplug;
  shown: boolean;
  onSave: (codeplug: Codeplug) => void;
}) {
  const [name, setName] = useState("");
  const [kind, setKind] = useState<KeyKind>("arc4");
  const [id, setId] = useState("");
  const [text, setText] = useState("");
  const keys = codeplug.keys ?? [];
  const number = parseWhole(id, 1, MAX_KEY_ID);
  const hex = parseKey(text, kind);
  const free = name.trim() !== "" && keys.every((key) => key.name !== name.trim());
  const digits = KEY_KINDS.find((entry) => entry.value === kind)?.digits;
  return (
    <tr className="border-t border-line">
      <td className={CELL}>
        <Input
          className={`${FIELD} w-28`}
          aria-label="New key name"
          placeholder="Name"
          value={name}
          onChange={(event) => setName(event.target.value)}
        />
      </td>
      <td className={CELL}>
        <Select
          label="New key kind"
          className="w-24"
          value={kind}
          options={KEY_KINDS}
          onChange={setKind}
        />
      </td>
      <td className={CELL}>
        <Input
          className={`${FIELD} w-16`}
          aria-label="New key ID"
          placeholder="ID"
          inputMode="numeric"
          value={id}
          onChange={(event) => setId(event.target.value)}
        />
      </td>
      <td className={CELL}>
        <Input
          className={`${FIELD} w-full`}
          type={shown ? "text" : "password"}
          autoComplete="off"
          aria-label="New key"
          placeholder={`${digits} hex digits`}
          value={text}
          onChange={(event) => setText(event.target.value)}
        />
      </td>
      <td className={CELL}>
        <Button
          type="button"
          className={BTN_SM}
          disabled={!free || number === null || hex === null}
          onClick={() => {
            if (number !== null && hex !== null) {
              onSave({
                ...codeplug,
                keys: [...keys, { name: name.trim(), kind, id: number, key: hex }],
              });
              setName("");
              setId("");
              setText("");
            }
          }}
        >
          Add
        </Button>
      </td>
    </tr>
  );
}

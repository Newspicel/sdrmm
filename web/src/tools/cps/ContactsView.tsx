import { useState } from "react";
import { Button, Input } from "../../components/BaseControls";
import { ConfirmButton } from "../../components/ConfirmButton";
import { BTN_SM, FIELD, TABLE_CELL, TABLE_HEAD } from "../../components/controls";
import { Select } from "../../components/Select";
import type { Codeplug, CodeplugContact, RadioModelDescriptor } from "../../lib/types";
import { Labelled } from "./ChannelEditor";
import { CommitField } from "./CommitField";
import { useEntryExtras } from "./EntryExtras";
import { contactInUse, MAX_DMR_ID, parseWhole, withContact } from "./edit";
import { removed, renamed } from "./entries";

const KINDS: { value: NonNullable<CodeplugContact["kind"]>; label: string }[] = [
  { value: "group", label: "Group" },
  { value: "private", label: "Private" },
  { value: "all", label: "All" },
];

export function ContactsView({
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
  const [picked, setPicked] = useState(0);
  const contacts = codeplug.contacts ?? [];
  const contact = contacts[picked];
  const extras = useEntryExtras({
    codeplug,
    models,
    modelId,
    entry: ["contacts", contact?.name],
    onSave,
  });
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2">
      <div className="flex flex-wrap items-end gap-2">
        {contact !== undefined && (
          <>
            <Labelled name="Name">
              <CommitField
                label="Name"
                className="w-36"
                value={contact.name}
                onCommit={(text) => {
                  const next = renamed(codeplug, models, "contacts", picked, text);
                  if (next !== null) {
                    onSave(next);
                  }
                }}
              />
            </Labelled>
            <Labelled name="Number">
              <CommitField
                label="Number"
                value={String(contact.number)}
                onCommit={(text) => {
                  const number = parseWhole(text, 1, MAX_DMR_ID);
                  if (number !== null) {
                    onSave(withContact(codeplug, picked, { number }));
                  }
                }}
              />
            </Labelled>
            <Labelled name="Kind">
              <Select
                label="Kind"
                className="w-24"
                value={contact.kind ?? "group"}
                options={KINDS}
                onChange={(kind) => onSave(withContact(codeplug, picked, { kind }))}
              />
            </Labelled>
            <ConfirmButton
              label="Remove"
              size="md"
              disabled={contactInUse(codeplug, contact.name)}
              title={contactInUse(codeplug, contact.name) ? "A channel or list uses it" : undefined}
              onConfirm={() => onSave(removed(codeplug, models, "contacts", picked))}
            />
          </>
        )}
        {extras.button}
        <AddContact codeplug={codeplug} onSave={onSave} />
      </div>
      {extras.cells}
      <div className="min-h-0 flex-1 overflow-auto rounded-control border border-line">
        <table className="w-full border-collapse">
          <thead className="sticky top-0 bg-panel-3">
            <tr>
              <th className={TABLE_HEAD}>Name</th>
              <th className={TABLE_HEAD}>Kind</th>
              <th className={TABLE_HEAD}>Number</th>
            </tr>
          </thead>
          <tbody>
            {contacts.map((entry, index) => (
              <tr
                key={entry.name}
                className={`border-t border-line ${index === picked ? "bg-panel-2" : ""}`}
              >
                <td className={TABLE_CELL}>
                  <Button
                    type="button"
                    className="w-full text-left text-ink"
                    onClick={() => setPicked(index)}
                  >
                    {entry.name}
                  </Button>
                </td>
                <td className={`${TABLE_CELL} text-ink-dim`}>{entry.kind ?? "group"}</td>
                <td className={TABLE_CELL}>{entry.number}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function AddContact({
  codeplug,
  onSave,
}: {
  codeplug: Codeplug;
  onSave: (codeplug: Codeplug) => void;
}) {
  const [name, setName] = useState("");
  const [text, setText] = useState("");
  const contacts = codeplug.contacts ?? [];
  const number = parseWhole(text, 1, MAX_DMR_ID);
  const free = name.trim() !== "" && contacts.every((contact) => contact.name !== name.trim());
  return (
    <>
      <Labelled name="New talkgroup">
        <Input
          className={`${FIELD} w-32`}
          aria-label="New talkgroup name"
          placeholder="Name"
          value={name}
          onChange={(event) => setName(event.target.value)}
        />
      </Labelled>
      <Input
        className={`${FIELD} w-24`}
        aria-label="New talkgroup number"
        placeholder="Number"
        inputMode="numeric"
        value={text}
        onChange={(event) => setText(event.target.value)}
      />
      <Button
        type="button"
        className={`${BTN_SM} h-7`}
        disabled={!free || number === null}
        onClick={() => {
          if (number !== null) {
            onSave({
              ...codeplug,
              contacts: [...contacts, { name: name.trim(), kind: "group", number }],
            });
            setName("");
            setText("");
          }
        }}
      >
        Add
      </Button>
    </>
  );
}

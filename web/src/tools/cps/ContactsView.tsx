import { Plus } from "lucide-react";
import { useState } from "react";
import { Button, Input } from "../../components/BaseControls";
import { BTN, BTN_PRIMARY, FIELD } from "../../components/controls";
import { Icon } from "../../components/Icon";
import { Popover } from "../../components/Popover";
import { Select } from "../../components/Select";
import type { Codeplug, CodeplugContact, RadioModelDescriptor } from "../../lib/types";
import { CommitField } from "./CommitField";
import { EntryExtras } from "./EntryExtras";
import { type Column, EntryTable, useFind } from "./EntryTable";
import { contactInUse, MAX_DMR_ID, parseWhole, withContact } from "./edit";
import { removed, renamed } from "./entries";
import { EntryName, FieldGroup, Labelled, ListAndEntry, TOOLBAR, Used } from "./Inspector";

const KINDS: { value: NonNullable<CodeplugContact["kind"]>; label: string }[] = [
  { value: "group", label: "Group" },
  { value: "private", label: "Private" },
  { value: "all", label: "All" },
];

const kindLabel = (contact: CodeplugContact) =>
  KINDS.find(({ value }) => value === (contact.kind ?? "group"))?.label;

const COLUMNS: readonly Column<CodeplugContact>[] = [
  { label: "Number", cell: ({ number }) => number, strong: true },
  { label: "Kind", cell: kindLabel },
];

interface ContactsProps {
  codeplug: Codeplug;
  models: readonly RadioModelDescriptor[];
  modelId: string | null | undefined;
  onSave: (codeplug: Codeplug) => void;
}

export function ContactsView(props: ContactsProps) {
  const { codeplug, models, modelId, onSave } = props;
  const [picked, setPicked] = useState(0);
  const contacts = codeplug.contacts ?? [];
  const find = useFind(
    contacts,
    "Find a contact",
    (contact) => `${contact.name} ${contact.number} ${kindLabel(contact)}`,
  );
  return (
    <ListAndEntry
      list={
        <>
          <div className={TOOLBAR}>
            {find.field}
            <Popover
              label={
                <>
                  <Icon glyph={Plus} />
                  Add
                </>
              }
              triggerClass={BTN}
              width="w-64"
            >
              {(close) => (
                <AddContact
                  contacts={contacts}
                  onAdd={(contact) => {
                    onSave({ ...codeplug, contacts: [...contacts, contact] });
                    setPicked(contacts.length);
                    find.clear();
                    close();
                  }}
                />
              )}
            </Popover>
            <Used
              count={contacts.length}
              most={models.find(({ id }) => id === modelId)?.limits.contacts}
            />
          </div>
          <EntryTable
            entries={contacts}
            shown={find.shown}
            columns={COLUMNS}
            picked={picked}
            onPick={setPicked}
          />
        </>
      }
      entry={<ContactEntry {...props} picked={picked} onPick={setPicked} />}
    />
  );
}

function ContactEntry({
  codeplug,
  models,
  modelId,
  onSave,
  picked,
  onPick,
}: ContactsProps & { picked: number; onPick: (index: number) => void }) {
  const contact = codeplug.contacts?.[picked];
  if (contact === undefined) {
    return null;
  }
  return (
    <>
      <EntryName
        name={contact.name}
        locked={contactInUse(codeplug, contact.name) ? "A channel or list uses it" : undefined}
        onRename={(text) => {
          const next = renamed(codeplug, models, "contacts", picked, text);
          if (next !== null) {
            onSave(next);
          }
        }}
        onRemove={() => {
          onSave(removed(codeplug, models, "contacts", picked));
          onPick(Math.max(0, picked - 1));
        }}
      />
      <FieldGroup name="Call">
        <Labelled name="Number">
          <CommitField
            label="Number"
            className="w-full"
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
            className="w-full"
            value={contact.kind ?? "group"}
            options={KINDS}
            onChange={(kind) => onSave(withContact(codeplug, picked, { kind }))}
          />
        </Labelled>
      </FieldGroup>
      <EntryExtras
        codeplug={codeplug}
        models={models}
        modelId={modelId}
        entry={["contacts", contact.name]}
        onSave={onSave}
      />
    </>
  );
}

function AddContact({
  contacts,
  onAdd,
}: {
  contacts: readonly CodeplugContact[];
  onAdd: (contact: CodeplugContact) => void;
}) {
  const [name, setName] = useState("");
  const [text, setText] = useState("");
  const [kind, setKind] = useState<NonNullable<CodeplugContact["kind"]>>("group");
  const number = parseWhole(text, 1, MAX_DMR_ID);
  const free = name.trim() !== "" && contacts.every((contact) => contact.name !== name.trim());
  return (
    <div className="flex flex-col gap-2.5">
      <Labelled name="Name">
        <Input
          className={`${FIELD} w-full`}
          aria-label="New contact name"
          value={name}
          onChange={(event) => setName(event.target.value)}
        />
      </Labelled>
      <Labelled name="Number">
        <Input
          className={`${FIELD} w-full`}
          aria-label="New contact number"
          inputMode="numeric"
          value={text}
          onChange={(event) => setText(event.target.value)}
        />
      </Labelled>
      <Labelled name="Kind">
        <Select
          label="New contact kind"
          className="w-full"
          value={kind}
          options={KINDS}
          onChange={setKind}
        />
      </Labelled>
      <Button
        type="button"
        className={`${BTN_PRIMARY} justify-center`}
        disabled={!free || number === null}
        onClick={() => {
          if (number !== null) {
            onAdd({ name: name.trim(), kind, number });
          }
        }}
      >
        Add contact
      </Button>
    </div>
  );
}

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus } from "lucide-react";
import { type ReactNode, useState } from "react";
import { Button, Input } from "../../components/BaseControls";
import { ConfirmButton } from "../../components/ConfirmButton";
import { ALERT, BTN_PRIMARY, FIELD, ICON_BTN_SM } from "../../components/controls";
import { Icon } from "../../components/Icon";
import { Popover } from "../../components/Popover";
import { Select } from "../../components/Select";
import {
  CPS_LIBRARY_KEY,
  cpsLibraryQuery,
  createCpsDevice,
  createCpsGroup,
  createCpsUser,
  deleteCpsCodeplug,
  deleteCpsDevice,
  deleteCpsGroup,
  deleteCpsUser,
  radioModelsQuery,
} from "../../lib/api";
import type { CpsGroup } from "../../lib/types";
import { modelLabel, modelName } from "./cps";
import { Labelled, REMOVE_ICON } from "./Inspector";

/** What the page shows: a codeplug, or a group of radios that share one. */
export interface Opened {
  kind: "codeplug" | "group";
  id: number;
}

const INLINE = { meta: { errors: "inline" } } as const;

const REMOVE = {
  codeplug: deleteCpsCodeplug,
  group: deleteCpsGroup,
  user: deleteCpsUser,
  device: deleteCpsDevice,
};

interface Target {
  kind: keyof typeof REMOVE;
  id: number;
}

function useRefresh() {
  const queryClient = useQueryClient();
  return () => queryClient.invalidateQueries({ queryKey: CPS_LIBRARY_KEY });
}

export function LibraryPanel({
  opened,
  onOpen,
}: {
  opened: Opened | null;
  onOpen: (opened: Opened | null) => void;
}) {
  const library = useQuery(cpsLibraryQuery()).data;
  const models = useQuery(radioModelsQuery()).data?.models ?? [];
  const refresh = useRefresh();
  const drop = useMutation({
    ...INLINE,
    mutationFn: async ({ kind, id }: Target) => REMOVE[kind](id),
    onSuccess: async (_, target) => {
      if (target.kind === opened?.kind && target.id === opened.id) {
        onOpen(null);
      }
      await refresh();
    },
  });
  const row = (target: Target, name: string) => ({
    name,
    onRemove: () => drop.mutate(target),
  });
  const opens = (kind: Opened["kind"], id: number) => ({
    open: opened?.kind === kind && opened.id === id,
    onOpen: () => onOpen({ kind, id }),
  });

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-auto p-2">
      {drop.error !== null && <p className={ALERT}>{drop.error.message}</p>}
      <Shelf name="Codeplugs" empty={library?.codeplugs.length === 0}>
        {library?.codeplugs.map(({ id, name, model_id, counts }) => (
          <Item
            key={id}
            {...row({ kind: "codeplug", id }, name)}
            {...opens("codeplug", id)}
            detail={modelName(models, model_id)}
            count={`${counts.channels} ch`}
          />
        ))}
      </Shelf>
      <Shelf
        name="Groups"
        empty={library?.groups.length === 0}
        add="Add group"
        renderForm={(close) => (
          <AddGroup
            onAdded={(id) => {
              close();
              onOpen({ kind: "group", id });
            }}
          />
        )}
      >
        {library?.groups.map((group) => (
          <Item
            key={group.id}
            {...row({ kind: "group", id: group.id }, group.name)}
            {...opens("group", group.id)}
            detail={upToDate(group)}
          />
        ))}
      </Shelf>
      <Shelf
        name="Operators"
        empty={library?.users.length === 0}
        add="Add operator"
        renderForm={(close) => <AddOperator onAdded={close} />}
      >
        {library?.users.map((user) => (
          <Item
            key={user.id}
            {...row({ kind: "user", id: user.id }, user.callsign ?? user.name)}
            detail={user.dmr_id == null ? "No DMR ID" : String(user.dmr_id)}
          />
        ))}
      </Shelf>
      <Shelf
        name="Radios"
        empty={library?.devices.length === 0}
        add="Add radio"
        renderForm={(close) => <AddRadio onAdded={close} />}
      >
        {library?.devices.map((device) => (
          <Item
            key={device.id}
            {...row({ kind: "device", id: device.id }, device.name)}
            detail={modelName(models, device.model_id)}
          />
        ))}
      </Shelf>
    </div>
  );
}

function upToDate({ radios }: CpsGroup): string {
  const current = radios.filter((radio) => radio.state === "current").length;
  return `${current} of ${radios.length} up to date`;
}

function Shelf({
  name,
  empty,
  add,
  renderForm,
  children,
}: {
  name: string;
  empty: boolean;
  add?: string;
  renderForm?: (close: () => void) => ReactNode;
  children: ReactNode;
}) {
  return (
    <section aria-label={name}>
      <header className="flex h-6 items-center justify-between pr-1 pl-2">
        <h3 className="text-xs font-semibold text-ink">{name}</h3>
        {renderForm !== undefined && (
          <Popover
            label={<Icon glyph={Plus} />}
            triggerClass={ICON_BTN_SM}
            title={add}
            width="w-64"
          >
            {renderForm}
          </Popover>
        )}
      </header>
      {empty && <p className="px-2 py-1 text-xs text-ink-faint">None yet</p>}
      {children}
    </section>
  );
}

function Item({
  name,
  detail,
  count,
  open = false,
  onOpen,
  onRemove,
}: {
  name: string;
  detail: string;
  count?: string;
  open?: boolean;
  onOpen?: () => void;
  onRemove: () => void;
}) {
  const text = (
    <>
      <span className={`block truncate text-xs ${open ? "font-medium text-accent" : "text-ink"}`}>
        {name}
      </span>
      <span className="flex gap-2 text-2xs text-ink-faint">
        <span className="min-w-0 flex-1 truncate">{detail}</span>
        {count !== undefined && <span className="font-mono">{count}</span>}
      </span>
    </>
  );
  return (
    <div
      className={`group flex items-center gap-1 rounded-control pr-1 ${
        open ? "bg-accent/15" : onOpen === undefined ? "" : "hover:bg-panel-2"
      }`}
    >
      {onOpen === undefined ? (
        <div className="min-w-0 flex-1 px-2 py-1">{text}</div>
      ) : (
        <Button
          type="button"
          aria-current={open}
          className="min-w-0 flex-1 px-2 py-1 text-left"
          onClick={onOpen}
        >
          {text}
        </Button>
      )}
      <ConfirmButton label={`Remove ${name}`} size="icon" icon={REMOVE_ICON} onConfirm={onRemove} />
    </div>
  );
}

function AddForm({
  label,
  ready,
  error,
  onAdd,
  children,
}: {
  label: string;
  ready: boolean;
  error: Error | null;
  onAdd: () => void;
  children: ReactNode;
}) {
  return (
    <div className="flex flex-col gap-2.5">
      {children}
      {error !== null && <p className="text-xs text-danger">{error.message}</p>}
      <Button
        type="button"
        className={`${BTN_PRIMARY} justify-center`}
        disabled={!ready}
        onClick={onAdd}
      >
        {label}
      </Button>
    </div>
  );
}

function TextInput({
  name,
  label,
  value,
  numeric = false,
  onChange,
}: {
  name: string;
  label: string;
  value: string;
  numeric?: boolean;
  onChange: (text: string) => void;
}) {
  return (
    <Labelled name={name}>
      <Input
        className={`${FIELD} w-full`}
        aria-label={label}
        inputMode={numeric ? "numeric" : undefined}
        value={value}
        onChange={(event) => onChange(event.target.value)}
      />
    </Labelled>
  );
}

function AddGroup({ onAdded }: { onAdded: (id: number) => void }) {
  const refresh = useRefresh();
  const [name, setName] = useState("");
  const add = useMutation({
    ...INLINE,
    mutationFn: async () => createCpsGroup({ name: name.trim() }),
    onSuccess: async (id) => {
      await refresh();
      onAdded(id);
    },
  });
  return (
    <AddForm
      label="Add group"
      ready={name.trim() !== "" && !add.isPending}
      error={add.error}
      onAdd={() => add.mutate()}
    >
      <TextInput name="Name" label="New group name" value={name} onChange={setName} />
    </AddForm>
  );
}

function AddOperator({ onAdded }: { onAdded: () => void }) {
  const refresh = useRefresh();
  const [name, setName] = useState("");
  const [callsign, setCallsign] = useState("");
  const [dmrId, setDmrId] = useState("");
  const add = useMutation({
    ...INLINE,
    mutationFn: async () =>
      createCpsUser({
        name: name.trim(),
        callsign: callsign.trim() === "" ? undefined : callsign.trim(),
        dmr_id: dmrId.trim() === "" ? undefined : Number(dmrId),
      }),
    onSuccess: async () => {
      await refresh();
      onAdded();
    },
  });
  return (
    <AddForm
      label="Add operator"
      ready={name.trim() !== "" && !add.isPending}
      error={add.error}
      onAdd={() => add.mutate()}
    >
      <TextInput name="Name" label="Operator name" value={name} onChange={setName} />
      <TextInput name="Callsign" label="Callsign" value={callsign} onChange={setCallsign} />
      <TextInput name="DMR ID" label="DMR ID" numeric value={dmrId} onChange={setDmrId} />
    </AddForm>
  );
}

function AddRadio({ onAdded }: { onAdded: () => void }) {
  const refresh = useRefresh();
  const models = useQuery(radioModelsQuery()).data?.models ?? [];
  const [name, setName] = useState("");
  const [picked, setPicked] = useState("");
  const model = picked === "" ? (models[0]?.id ?? "") : picked;
  const add = useMutation({
    ...INLINE,
    mutationFn: async () => createCpsDevice({ name: name.trim(), model_id: model }),
    onSuccess: async () => {
      await refresh();
      onAdded();
    },
  });
  return (
    <AddForm
      label="Add radio"
      ready={name.trim() !== "" && model !== "" && !add.isPending}
      error={add.error}
      onAdd={() => add.mutate()}
    >
      <TextInput name="Name" label="Radio name" value={name} onChange={setName} />
      <Labelled name="Model">
        <Select
          label="New radio model"
          className="w-full"
          value={model}
          options={models.map((entry) => ({ value: entry.id, label: modelLabel(entry) }))}
          onChange={setPicked}
        />
      </Labelled>
    </AddForm>
  );
}

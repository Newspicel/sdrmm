import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { Button, Input } from "../../components/BaseControls";
import { ConfirmButton } from "../../components/ConfirmButton";
import { BTN, FIELD, TABLE_HEAD } from "../../components/controls";
import { Select } from "../../components/Select";
import { addCpsGroupRadio, saveCpsGroup, saveCpsUser, writeCpsGroupRadio } from "../../lib/api";
import type { failuresShownTogether } from "../../lib/mutations";
import type {
  CpsGroup,
  CpsGroupRadio,
  CpsGroupRequest,
  CpsJob,
  CpsLibraryResponse,
  CpsUser,
  RadioModelDescriptor,
} from "../../lib/types";
import { CommitField } from "./CommitField";
import { GROUP_STATES, groupRadioIsWritable, modelLabel } from "./cps";
import { parseWhole } from "./edit";
import { Labelled, REMOVE_ICON } from "./Inspector";
import { ReportView } from "./ReportView";

const MAX_DMR_ID = 0xff_ffff;
const CELL = "px-2 py-1 align-middle font-mono text-xs tabular-nums";

type Shared = ReturnType<typeof failuresShownTogether>;

export function GroupPanel({
  groupId,
  library,
  models,
  port,
  busy,
  job,
  failures,
  onChanged,
}: {
  groupId: number;
  library: CpsLibraryResponse;
  models: readonly RadioModelDescriptor[];
  port: string;
  busy: boolean;
  job: CpsJob | null;
  failures: Shared;
  onChanged: () => Promise<void>;
}) {
  const group = library.groups.find((entry) => entry.id === groupId);
  const save = useMutation({
    mutationFn: async ({ id, ...request }: { id: number } & Parameters<typeof saveCpsGroup>[1]) =>
      saveCpsGroup(id, request),
    onSuccess: onChanged,
    ...failures,
  });
  const share = (entry: CpsGroup, change: Partial<CpsGroupRequest>) =>
    save.mutate({
      id: entry.id,
      name: entry.name,
      codeplug_id: entry.codeplug_id,
      device_ids: entry.radios.map((radio) => radio.device_id),
      ...change,
    });

  if (group === undefined) {
    return null;
  }
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <section className="flex shrink-0 flex-wrap items-end gap-2 border-b border-line bg-panel px-3 py-2">
        <Labelled name="Group">
          <CommitField
            label="Group name"
            className="w-48"
            value={group.name}
            onCommit={(text) => {
              if (text.trim() !== "") {
                share(group, { name: text.trim() });
              }
            }}
          />
        </Labelled>
        <Labelled name="Shared codeplug">
          <Select
            label="Shared codeplug"
            className="w-56"
            value={group.codeplug_id ?? 0}
            options={[
              { value: 0, label: "Pick a codeplug…", disabled: true },
              ...library.codeplugs.map((info) => ({ value: info.id, label: info.name })),
            ]}
            onChange={(id) => share(group, { codeplug_id: id })}
          />
        </Labelled>
        <Progress group={group} />
      </section>
      <ReportView report={reportOf(group, job)} />
      <Radios
        group={group}
        library={library}
        models={models}
        port={port}
        busy={busy}
        failures={failures}
        onChanged={onChanged}
        onLeave={(device) =>
          share(group, {
            device_ids: group.radios.map((radio) => radio.device_id).filter((id) => id !== device),
          })
        }
      />
    </div>
  );
}

/** How many radios have the shared codeplug as it is now. */
function Progress({ group }: { group: CpsGroup }) {
  const all = group.radios.length;
  const current = group.radios.filter((radio) => radio.state === "current").length;
  return (
    <div className="ml-auto flex w-44 flex-col gap-1.5 pb-1">
      <span className="font-mono text-2xs text-ink-dim">
        {current} of {all} up to date
      </span>
      <div className="h-1.5 overflow-hidden rounded-inset bg-ok/25">
        <div
          className="h-full bg-ok transition-[width] duration-200"
          style={{ width: `${all === 0 ? 0 : (current / all) * 100}%` }}
        />
      </div>
    </div>
  );
}

/** Only a write to one of this group's radios reports here. */
function reportOf(group: CpsGroup, job: CpsJob | null) {
  const ours = group.radios.some((radio) => radio.device_id === job?.device_id);
  return ours && job?.kind === "write" ? (job.report ?? null) : null;
}

interface RadiosProps {
  group: CpsGroup;
  library: CpsLibraryResponse;
  models: readonly RadioModelDescriptor[];
  port: string;
  busy: boolean;
  failures: Shared;
  onChanged: () => Promise<void>;
  onLeave: (device: number) => void;
}

function Radios(props: RadiosProps) {
  const { group, port, failures, onChanged } = props;
  const write = useMutation({
    mutationFn: async (device: number) =>
      writeCpsGroupRadio(group.id, { device_id: device, port, confirm: true }),
    onSuccess: onChanged,
    ...failures,
  });
  const rename = useMutation({
    mutationFn: async ({ user, ...change }: { user: CpsUser; name?: string; dmr_id?: number }) =>
      saveCpsUser(user.id, {
        name: user.name,
        callsign: user.callsign,
        dmr_id: user.dmr_id,
        note: user.note,
        ...change,
      }),
    onSuccess: onChanged,
    ...failures,
  });
  return (
    <div className="min-h-0 flex-1 overflow-auto">
      <table className="w-full border-collapse">
        <thead className="sticky top-0 bg-panel-3">
          <tr>
            <th className={TABLE_HEAD}>Person</th>
            <th className={TABLE_HEAD}>DMR ID</th>
            <th className={TABLE_HEAD}>Radio</th>
            <th className={TABLE_HEAD}>State</th>
            <th className={TABLE_HEAD} />
          </tr>
        </thead>
        <tbody>
          {group.radios.map((radio) => (
            <RadioRow
              key={radio.device_id}
              {...props}
              radio={radio}
              onWrite={() => write.mutate(radio.device_id)}
              onPerson={(user, change) => rename.mutate({ user, ...change })}
            />
          ))}
          <AddRadio {...props} />
        </tbody>
      </table>
    </div>
  );
}

function RadioRow({
  library,
  models,
  port,
  busy,
  radio,
  onLeave,
  onWrite,
  onPerson,
}: RadiosProps & {
  radio: CpsGroupRadio;
  onWrite: () => void;
  onPerson: (user: CpsUser, change: { name?: string; dmr_id?: number }) => void;
}) {
  const device = library.devices.find((entry) => entry.id === radio.device_id);
  const owner = library.users.find((entry) => entry.id === device?.owner_id);
  const model = models.find((entry) => entry.id === device?.model_id);
  const state = GROUP_STATES[radio.state];
  return (
    <tr className="border-t border-line">
      <td className={CELL}>
        <CommitField
          label={`Name of ${owner?.name ?? device?.name}`}
          className="w-32"
          value={owner?.name ?? ""}
          disabled={owner === undefined}
          onCommit={(text) => {
            const name = text.trim();
            if (name !== "" && owner !== undefined) {
              onPerson(owner, { name });
            }
          }}
        />
      </td>
      <td className={CELL}>
        <CommitField
          label={`DMR ID of ${owner?.name ?? device?.name}`}
          className="w-24"
          value={owner?.dmr_id == null ? "" : String(owner.dmr_id)}
          disabled={owner === undefined}
          onCommit={(text) => {
            const id = parseWhole(text, 1, MAX_DMR_ID);
            if (id !== null && owner !== undefined) {
              onPerson(owner, { dmr_id: id });
            }
          }}
        />
      </td>
      <td className={`${CELL} text-ink-dim`} title={device?.name}>
        {model === undefined ? device?.model_id : modelLabel(model)}
      </td>
      <td className={`${CELL} ${state.tone}`} title={device?.written_at ?? undefined}>
        {state.label}
      </td>
      <td className={CELL}>
        <div className="flex items-center justify-end gap-2">
          <ConfirmButton
            label="Write"
            size="sm"
            disabled={port === "" || busy || !groupRadioIsWritable(radio.state)}
            title={`Writes the shared codeplug to the radio on the chosen port as ${owner?.name}`}
            onConfirm={onWrite}
          />
          <ConfirmButton
            label={`Take ${owner?.name ?? device?.name} out`}
            size="icon"
            icon={REMOVE_ICON}
            onConfirm={() => onLeave(radio.device_id)}
          />
        </div>
      </td>
    </tr>
  );
}

function AddRadio({ group, models, failures, onChanged }: RadiosProps) {
  const [name, setName] = useState("");
  const [dmrId, setDmrId] = useState("");
  const [picked, setPicked] = useState("");
  const model = picked === "" ? (models[0]?.id ?? "") : picked;
  const number = parseWhole(dmrId, 1, MAX_DMR_ID);
  const add = useMutation({
    mutationFn: async (id: number) =>
      addCpsGroupRadio(group.id, { name: name.trim(), dmr_id: id, model_id: model }),
    onSuccess: async () => {
      setName("");
      setDmrId("");
      await onChanged();
    },
    ...failures,
  });
  return (
    <tr className="border-t border-line">
      <td className={CELL}>
        <Input
          className={`${FIELD} w-32`}
          aria-label="New person"
          placeholder="Name"
          value={name}
          onChange={(event) => setName(event.target.value)}
        />
      </td>
      <td className={CELL}>
        <Input
          className={`${FIELD} w-24`}
          aria-label="New DMR ID"
          placeholder="DMR ID"
          inputMode="numeric"
          value={dmrId}
          onChange={(event) => setDmrId(event.target.value)}
        />
      </td>
      <td className={CELL}>
        <Select
          label="New radio model"
          className="w-44"
          value={model}
          options={models.map((entry) => ({ value: entry.id, label: modelLabel(entry) }))}
          onChange={setPicked}
        />
      </td>
      <td className={CELL} />
      <td className={CELL}>
        <div className="flex justify-end">
          <Button
            type="button"
            className={BTN}
            disabled={name.trim() === "" || number === null || model === "" || add.isPending}
            onClick={() => {
              if (number !== null) {
                add.mutate(number);
              }
            }}
          >
            Add
          </Button>
        </div>
      </td>
    </tr>
  );
}

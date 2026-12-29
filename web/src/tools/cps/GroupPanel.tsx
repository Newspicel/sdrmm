import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { Button, Input } from "../../components/BaseControls";
import { ConfirmButton } from "../../components/ConfirmButton";
import { BTN, FIELD, TABLE_HEAD } from "../../components/controls";
import { Select } from "../../components/Select";
import {
  addCpsGroupRadio,
  createCpsGroup,
  deleteCpsGroup,
  saveCpsGroup,
  saveCpsUser,
  writeCpsGroupRadio,
} from "../../lib/api";
import type { failuresShownTogether } from "../../lib/mutations";
import type {
  CpsGroup,
  CpsGroupRadio,
  CpsJob,
  CpsLibraryResponse,
  CpsUser,
  RadioModelDescriptor,
} from "../../lib/types";
import { Labelled } from "./ChannelEditor";
import { CommitField } from "./CommitField";
import { GROUP_STATES, groupRadioIsWritable, modelLabel } from "./cps";
import { parseWhole } from "./edit";
import { ReportView } from "./ReportView";

const MAX_DMR_ID = 0xff_ffff;
const CELL = "px-2 py-1 align-middle font-mono text-xs tabular-nums";

type Shared = ReturnType<typeof failuresShownTogether>;

export function GroupPanel({
  library,
  models,
  port,
  busy,
  job,
  failures,
  onChanged,
}: {
  library: CpsLibraryResponse;
  models: readonly RadioModelDescriptor[];
  port: string;
  busy: boolean;
  job: CpsJob | null;
  failures: Shared;
  onChanged: () => Promise<void>;
}) {
  const [picked, setPicked] = useState(0);
  const [name, setName] = useState("");
  const group = library.groups.find((entry) => entry.id === picked) ?? library.groups[0];

  const add = useMutation({
    mutationFn: async () => createCpsGroup({ name: name.trim() }),
    onSuccess: async (id) => {
      setName("");
      await onChanged();
      setPicked(id);
    },
    ...failures,
  });
  const save = useMutation({
    mutationFn: async ({ id, ...request }: { id: number } & Parameters<typeof saveCpsGroup>[1]) =>
      saveCpsGroup(id, request),
    onSuccess: onChanged,
    ...failures,
  });
  const remove = useMutation({
    mutationFn: deleteCpsGroup,
    onSuccess: onChanged,
    ...failures,
  });
  const share = (entry: CpsGroup, change: { codeplug_id?: number; device_ids?: number[] }) =>
    save.mutate({
      id: entry.id,
      name: entry.name,
      codeplug_id: entry.codeplug_id,
      device_ids: entry.radios.map((radio) => radio.device_id),
      ...change,
    });

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2">
      <section className="flex flex-wrap items-end gap-2">
        <Labelled name="Group">
          <Select
            label="Group"
            className="w-40"
            value={group?.id ?? 0}
            options={
              group === undefined
                ? [{ value: 0, label: "None yet" }]
                : library.groups.map((entry) => ({ value: entry.id, label: entry.name }))
            }
            onChange={setPicked}
          />
        </Labelled>
        {group !== undefined && (
          <>
            <Labelled name="Shared codeplug">
              <Select
                label="Shared codeplug"
                className="w-52"
                value={group.codeplug_id ?? 0}
                options={[
                  { value: 0, label: "Pick a codeplug…", disabled: true },
                  ...library.codeplugs.map((info) => ({ value: info.id, label: info.name })),
                ]}
                onChange={(id) => share(group, { codeplug_id: id })}
              />
            </Labelled>
            <ConfirmButton
              label="Remove group"
              size="md"
              title="The people and radios stay in the library"
              onConfirm={() => remove.mutate(group.id)}
            />
          </>
        )}
        <Input
          className={`${FIELD} w-32`}
          aria-label="New group name"
          placeholder="New group"
          value={name}
          onChange={(event) => setName(event.target.value)}
        />
        <Button
          type="button"
          className={BTN}
          disabled={name.trim() === "" || add.isPending}
          onClick={() => add.mutate()}
        >
          Add group
        </Button>
      </section>
      {group !== undefined && (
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
              device_ids: group.radios
                .map((radio) => radio.device_id)
                .filter((id) => id !== device),
            })
          }
        />
      )}
      <ReportView report={reportOf(group, job)} />
    </div>
  );
}

/** Only a write to one of this group's radios reports here. */
function reportOf(group: CpsGroup | undefined, job: CpsJob | null) {
  const ours = group?.radios.some((radio) => radio.device_id === job?.device_id) === true;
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
  const current = group.radios.filter((radio) => radio.state === "current").length;
  return (
    <div className="min-h-0 overflow-auto rounded-control border border-line">
      <table className="w-full border-collapse">
        <thead className="sticky top-0 bg-panel-3">
          <tr>
            <th className={TABLE_HEAD}>Person</th>
            <th className={TABLE_HEAD}>DMR ID</th>
            <th className={TABLE_HEAD}>Radio</th>
            <th className={TABLE_HEAD}>
              {current} of {group.radios.length} up to date
            </th>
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
        <div className="flex justify-end gap-1">
          <ConfirmButton
            label="Write"
            size="sm"
            disabled={port === "" || busy || !groupRadioIsWritable(radio.state)}
            title={`Writes the shared codeplug to the radio on the chosen port as ${owner?.name}`}
            onConfirm={onWrite}
          />
          <ConfirmButton label="Remove" size="sm" onConfirm={() => onLeave(radio.device_id)} />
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

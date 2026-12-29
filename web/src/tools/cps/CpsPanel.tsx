import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { Button, Input } from "../../components/BaseControls";
import { ConfirmButton } from "../../components/ConfirmButton";
import { ALERT, BTN, BTN_PRIMARY, BTN_SM, CHIP, FIELD, LABEL } from "../../components/controls";
import { Segmented } from "../../components/Segmented";
import { Select } from "../../components/Select";
import {
  CPS_LIBRARY_KEY,
  cancelCpsJob,
  convertCpsCodeplug,
  cpsCodeplugQuery,
  cpsJobsQuery,
  cpsLibraryQuery,
  cpsPortsQuery,
  identifyRadio,
  mergeCpsCodeplug,
  radioModelsQuery,
  readRadio,
  saveCpsCodeplug,
  writeRadio,
} from "../../lib/api";
import { failuresShownTogether, useLatestFailure } from "../../lib/mutations";
import type {
  Codeplug,
  ConversionReport,
  CpsCodeplugDetail,
  CpsCodeplugInfo,
  CpsJob,
  CpsPort,
  CpsUser,
  MergeMode,
  RadioModelDescriptor,
} from "../../lib/types";
import { CodeplugView } from "./CodeplugView";
import {
  anyActive,
  candidateModels,
  describeJob,
  jobEnded,
  jobPercent,
  landedJob,
  latestJob,
  modelLabel,
  portOptions,
} from "./cps";
import { GroupPanel } from "./GroupPanel";
import { LibraryPanel } from "./LibraryPanel";
import { ReportView } from "./ReportView";

const JOB_POLL_MS = 400;

const CPS_ACTIONS = ["cps-action"] as const;

/** Every radio and codeplug action reports here; the panel shows the newest one's failure. */
const failures = failuresShownTogether(CPS_ACTIONS);

type View = "codeplug" | "group";

const VIEWS: { value: View; label: string }[] = [
  { value: "codeplug", label: "Codeplug" },
  { value: "group", label: "Groups" },
];

const MERGE_MODES: { value: MergeMode; label: string }[] = [
  { value: "union", label: "Add what is missing" },
  { value: "append", label: "Append" },
  { value: "replace", label: "Replace" },
];

export interface CpsPanelProps {
  /** Beside the port list, for a page that has to ask for a port first. */
  renderPortAction?: (onPort: (port: string) => void) => ReactNode;
  /** Under the library, for a page that keeps it in files. */
  renderLibraryAction?: (
    selected: number | null,
    onSelect: (id: number | null) => void,
  ) => ReactNode;
}

export function CpsPanel({ renderPortAction, renderLibraryAction }: CpsPanelProps = {}) {
  const ports = useQuery(cpsPortsQuery());
  const models = useQuery(radioModelsQuery());
  const library = useQuery(cpsLibraryQuery());
  const queryClient = useQueryClient();

  const [port, setPort] = useState("");
  const [modelId, setModelId] = useState("");
  const [userId, setUserId] = useState(0);
  const [selected, setSelected] = useState<number | null>(null);
  const [view, setView] = useState<View>("codeplug");
  const [edited, setEdited] = useState<EditReport | null>(null);
  const [name, setName] = useState("");
  const failure = useLatestFailure(CPS_ACTIONS);

  const { jobs, job, running } = useJobs(setSelected);

  const chosenPort: CpsPort | null =
    (ports.data?.ports ?? []).find((entry) => entry.port === port) ?? null;
  const offered = useMemo(
    () => candidateModels(chosenPort, models.data?.models ?? []),
    [chosenPort, models.data?.models],
  );
  const model = modelId === "" ? (offered[0]?.id ?? "") : modelId;
  const users = library.data?.users ?? [];

  const refresh = async () => {
    await queryClient.invalidateQueries({ queryKey: CPS_LIBRARY_KEY });
    await jobs.refetch();
  };

  const identify = useMutation({
    mutationFn: async () => identifyRadio(model, port),
    ...failures,
  });

  const read = useMutation({
    mutationFn: async () =>
      readRadio({
        model_id: model,
        port,
        name: name.trim() === "" ? undefined : name.trim(),
        user_id: userId === 0 ? undefined : userId,
      }),
    onMutate: () => setEdited(null),
    onSuccess: refresh,
    ...failures,
  });

  const write = useMutation({
    mutationFn: async () => {
      if (selected === null) {
        throw new Error("pick a codeplug first");
      }
      return writeRadio({
        model_id: model,
        port,
        codeplug_id: selected,
        user_id: userId === 0 ? undefined : userId,
        confirm: true,
      });
    },
    onMutate: () => setEdited(null),
    onSuccess: refresh,
    ...failures,
  });

  const stop = useMutation({
    mutationFn: async (id: number) => cancelCpsJob(id),
    onSuccess: refresh,
    ...failures,
  });
  const busy = running || read.isPending || write.isPending;

  return (
    <div className="flex h-full min-h-0 flex-col gap-3">
      <section className="flex flex-wrap items-end gap-2 rounded-control border border-line bg-panel-2 p-2">
        {renderPortAction?.(setPort)}
        <RadioFields
          ports={ports.data?.ports ?? []}
          port={port}
          onPort={setPort}
          offered={offered}
          model={model}
          onModel={setModelId}
          users={users}
          userId={userId}
          onUser={setUserId}
        />
        <Button
          type="button"
          className={BTN}
          disabled={port === "" || model === "" || identify.isPending || busy}
          onClick={() => identify.mutate()}
        >
          Identify
        </Button>
        <Input
          className={`${FIELD} w-40`}
          aria-label="Name for the read codeplug"
          placeholder="Name the read"
          value={name}
          onChange={(event) => setName(event.target.value)}
        />
        <Button
          type="button"
          className={BTN_PRIMARY}
          disabled={port === "" || model === "" || busy}
          onClick={() => read.mutate()}
        >
          Read radio
        </Button>
        <ConfirmButton
          label="Write to radio"
          size="md"
          disabled={port === "" || model === "" || selected === null || busy}
          onConfirm={() => write.mutate()}
          title="Reads the radio first, then writes back only the blocks that differ"
        />
        {identify.data !== undefined && (
          <span className={CHIP} title="What the radio answered">
            {identify.data.reported_model}
            {identify.data.firmware === undefined ? "" : ` · ${identify.data.firmware}`}
          </span>
        )}
      </section>

      {job !== null && <JobBar job={job} onStop={() => stop.mutate(job.id)} />}

      {failure !== null && <p className={ALERT}>{failure.message}</p>}

      <div className="flex min-h-0 flex-1 gap-3">
        <aside className="flex w-72 shrink-0 flex-col gap-3">
          <LibraryPanel selected={selected} onSelect={setSelected} />
          {renderLibraryAction?.(selected, setSelected)}
        </aside>

        <div className="flex min-h-0 flex-1 flex-col gap-2">
          <Segmented label="View" value={view} options={VIEWS} onChange={setView} />
          {view === "group" && library.data !== undefined && (
            <GroupPanel
              library={library.data}
              models={models.data?.models ?? []}
              port={port}
              busy={busy}
              job={job}
              failures={failures}
              onChanged={refresh}
            />
          )}
          {view === "codeplug" && (
            <CodeplugPane
              models={models.data?.models ?? []}
              model={model}
              userId={userId}
              selected={selected}
              codeplugs={library.data?.codeplugs ?? []}
              report={reportFor(selected, edited, job)}
              onReport={setEdited}
              refresh={refresh}
            />
          )}
        </div>
      </div>
    </div>
  );
}

function CodeplugPane({
  models,
  model,
  userId,
  selected,
  codeplugs,
  report,
  onReport,
  refresh,
}: {
  models: readonly RadioModelDescriptor[];
  model: string;
  userId: number;
  selected: number | null;
  codeplugs: readonly CpsCodeplugInfo[];
  report: ConversionReport | null;
  onReport: (edited: EditReport) => void;
  refresh: () => Promise<void>;
}) {
  const codeplug = useQuery(cpsCodeplugQuery(selected));
  const [mergeSource, setMergeSource] = useState(0);
  const [mergeMode, setMergeMode] = useState<MergeMode>("union");
  const [targetModel, setTargetModel] = useState("");
  const target = targetModel === "" ? model : targetModel;
  const save = useSave(refresh);
  const { convert, mergeIn } = useCodeplugEdits({
    selected,
    target,
    userId,
    mergeSource,
    mergeMode,
    onReport,
    refresh,
    refetchCodeplug: codeplug.refetch,
  });
  return (
    <>
      <CodeplugTools
        models={models}
        target={target}
        onTarget={setTargetModel}
        selected={selected}
        codeplugs={codeplugs}
        mergeSource={mergeSource}
        onMergeSource={setMergeSource}
        mergeMode={mergeMode}
        onMergeMode={setMergeMode}
        converting={convert.isPending}
        onConvert={() => convert.mutate()}
        merging={mergeIn.isPending}
        onMerge={() => mergeIn.mutate()}
      />
      <ReportView report={report} />
      {codeplug.error !== null && <p className={ALERT}>{codeplug.error.message}</p>}
      {codeplug.data !== undefined && (
        <CodeplugView
          key={codeplug.data.id}
          codeplug={codeplug.data.codeplug}
          models={models}
          modelId={codeplug.data.model_id}
          onSave={(next) => save.mutate({ ...codeplug.data, codeplug: next })}
        />
      )}
      {codeplug.data === undefined && codeplug.error === null && (
        <p className="text-xs text-ink-dim">
          {selected === null
            ? "Pick a codeplug on the left, or read one off a radio."
            : "Loading the codeplug…"}
        </p>
      )}
    </>
  );
}

const keyOf = (id: number) => cpsCodeplugQuery(id).queryKey;

/** Shows an edit at once, so the next one builds on it, and reloads what a refused one left. */
function useSave(refresh: () => Promise<void>) {
  const queryClient = useQueryClient();
  return useMutation({
    scope: { id: "cps-codeplug" },
    mutationFn: async (detail: CpsCodeplugDetail & { codeplug: Codeplug }) =>
      saveCpsCodeplug(detail.id, {
        name: detail.name,
        model_id: detail.model_id,
        device_id: detail.device_id,
        user_id: detail.user_id,
        codeplug: detail.codeplug,
      }),
    onMutate: (detail) => queryClient.setQueryData(keyOf(detail.id), detail),
    onSuccess: refresh,
    onError: (_, detail) => queryClient.invalidateQueries({ queryKey: keyOf(detail.id) }),
    ...failures,
  });
}

interface EditReport {
  codeplugId: number;
  report: ConversionReport;
}

/** A report belongs to the codeplug it was made for, so another one never shows it. */
function reportFor(
  selected: number | null,
  edited: EditReport | null,
  job: CpsJob | null,
): ConversionReport | null {
  if (selected === null) {
    return null;
  }
  if (edited?.codeplugId === selected) {
    return edited.report;
  }
  return job?.codeplug_id === selected ? (job.report ?? null) : null;
}

/** Polls transfer jobs while one runs, and refreshes the library when one lands. */
function useJobs(onRead: (codeplugId: number) => void) {
  const queryClient = useQueryClient();
  const jobs = useQuery({
    ...cpsJobsQuery(false),
    refetchInterval: (query) => (anyActive(query.state.data?.jobs ?? []) ? JOB_POLL_MS : false),
  });
  const job = latestJob(jobs.data?.jobs ?? []);
  const seen = useRef<CpsJob | null | undefined>(undefined);

  useEffect(() => {
    if (jobs.data === undefined) {
      return;
    }
    const landed = landedJob(seen.current, job);
    const ended = jobEnded(seen.current, job);
    seen.current = job;
    if (landed === null && !ended) {
      return;
    }
    void queryClient.invalidateQueries({ queryKey: CPS_LIBRARY_KEY });
    if (landed?.kind === "read" && landed.codeplug_id != null) {
      onRead(landed.codeplug_id);
    }
  }, [jobs.data, job, queryClient, onRead]);

  return { jobs, job, running: anyActive(jobs.data?.jobs ?? []) };
}

function useCodeplugEdits({
  selected,
  target,
  userId,
  mergeSource,
  mergeMode,
  onReport,
  refresh,
  refetchCodeplug,
}: {
  selected: number | null;
  target: string;
  userId: number;
  mergeSource: number;
  mergeMode: MergeMode;
  onReport: (edited: EditReport) => void;
  refresh: () => Promise<void>;
  refetchCodeplug: () => Promise<unknown>;
}) {
  const convert = useMutation({
    mutationFn: async () => {
      if (selected === null) {
        throw new Error("pick a codeplug first");
      }
      const { report } = await convertCpsCodeplug(selected, {
        target_model_id: target,
        user_id: userId === 0 ? undefined : userId,
        store: true,
      });
      return { codeplugId: selected, report };
    },
    onSuccess: async (edited) => {
      onReport(edited);
      await refresh();
    },
    ...failures,
  });

  const mergeIn = useMutation({
    mutationFn: async () => {
      if (selected === null || mergeSource === 0) {
        throw new Error("pick both codeplugs first");
      }
      const { report } = await mergeCpsCodeplug(selected, {
        source_id: mergeSource,
        mode: mergeMode,
        parts: [],
      });
      return { codeplugId: selected, report };
    },
    onSuccess: async (edited) => {
      onReport(edited);
      await refresh();
      await refetchCodeplug();
    },
    ...failures,
  });

  return { convert, mergeIn };
}

function JobBar({ job, onStop }: { job: CpsJob; onStop: () => void }) {
  return (
    <section className="flex items-center gap-3 rounded-control border border-line bg-panel-2 px-2 py-1.5">
      <span className="min-w-0 flex-1 truncate font-mono text-xs text-ink">{describeJob(job)}</span>
      <div className="h-1 w-40 overflow-hidden rounded-full bg-panel-3">
        <div
          className="h-full bg-accent transition-[width] duration-200"
          style={{ width: `${jobPercent(job)}%` }}
        />
      </div>
      {(job.state === "running" || job.state === "pending") && (
        <Button type="button" className={BTN_SM} onClick={onStop}>
          Stop
        </Button>
      )}
    </section>
  );
}

interface CodeplugToolsProps {
  models: readonly RadioModelDescriptor[];
  target: string;
  onTarget: (model: string) => void;
  selected: number | null;
  codeplugs: readonly CpsCodeplugInfo[];
  mergeSource: number;
  onMergeSource: (id: number) => void;
  mergeMode: MergeMode;
  onMergeMode: (mode: MergeMode) => void;
  converting: boolean;
  onConvert: () => void;
  merging: boolean;
  onMerge: () => void;
}

function CodeplugTools({
  models,
  target,
  onTarget,
  selected,
  codeplugs,
  mergeSource,
  onMergeSource,
  mergeMode,
  onMergeMode,
  converting,
  onConvert,
  merging,
  onMerge,
}: CodeplugToolsProps) {
  return (
    <section className="flex flex-wrap items-end gap-2">
      <label className="flex flex-col gap-1">
        <span className={LABEL}>Copy to</span>
        <Select
          label="Target radio model"
          className="w-52"
          value={target}
          options={models.map((entry) => ({
            value: entry.id,
            label: modelLabel(entry),
          }))}
          onChange={onTarget}
        />
      </label>
      <Button
        type="button"
        className={BTN}
        disabled={selected === null || converting}
        onClick={onConvert}
        title="Fits this codeplug to the target radio and stores it as a new one"
      >
        Copy for that radio
      </Button>
      <label className="flex flex-col gap-1">
        <span className={LABEL}>Take entries from</span>
        <Select
          label="Merge source"
          className="w-52"
          value={mergeSource}
          options={[
            { value: 0, label: "Pick a codeplug…" },
            ...codeplugs
              .filter((info) => info.id !== selected)
              .map((info) => ({ value: info.id, label: info.name })),
          ]}
          onChange={onMergeSource}
        />
      </label>
      <Select
        label="Merge mode"
        className="w-44"
        value={mergeMode}
        options={MERGE_MODES}
        onChange={onMergeMode}
      />
      <Button
        type="button"
        className={BTN}
        disabled={selected === null || mergeSource === 0 || merging}
        onClick={onMerge}
      >
        Merge in
      </Button>
    </section>
  );
}

interface RadioFieldsProps {
  ports: readonly CpsPort[];
  port: string;
  onPort: (port: string) => void;
  offered: readonly RadioModelDescriptor[];
  model: string;
  onModel: (model: string) => void;
  users: readonly CpsUser[];
  userId: number;
  onUser: (id: number) => void;
}

function RadioFields({
  ports,
  port,
  onPort,
  offered,
  model,
  onModel,
  users,
  userId,
  onUser,
}: RadioFieldsProps) {
  return (
    <>
      <label className="flex flex-col gap-1">
        <span className={LABEL}>Port</span>
        <Select
          label="Serial port"
          className="w-64"
          value={port}
          options={[{ value: "", label: "Pick a port…" }, ...portOptions(ports)]}
          onChange={onPort}
        />
      </label>
      <label className="flex flex-col gap-1">
        <span className={LABEL}>Radio</span>
        <Select
          label="Radio model"
          className="w-52"
          value={model}
          options={offered.map((entry) => ({ value: entry.id, label: modelLabel(entry) }))}
          onChange={onModel}
        />
      </label>
      <label className="flex flex-col gap-1">
        <span className={LABEL}>Operator</span>
        <Select
          label="Operator"
          className="w-40"
          value={userId}
          options={[
            { value: 0, label: "Leave as read" },
            ...users.map((user) => ({
              value: user.id,
              label: user.callsign ?? user.name,
            })),
          ]}
          onChange={onUser}
        />
      </label>
    </>
  );
}

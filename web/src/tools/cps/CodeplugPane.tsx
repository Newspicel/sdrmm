import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Button } from "../../components/BaseControls";
import { ALERT, BTN, BTN_PRIMARY } from "../../components/controls";
import { Popover } from "../../components/Popover";
import { Select } from "../../components/Select";
import {
  convertCpsCodeplug,
  cpsCodeplugQuery,
  mergeCpsCodeplug,
  saveCpsCodeplug,
} from "../../lib/api";
import type {
  Codeplug,
  ConversionReport,
  CpsCodeplugDetail,
  CpsCodeplugInfo,
  MergeMode,
  RadioModelDescriptor,
} from "../../lib/types";
import { CodeplugView } from "./CodeplugView";
import { CommitField } from "./CommitField";
import { modelLabel, modelName } from "./cps";
import { failures } from "./failures";
import { Labelled } from "./Inspector";
import { ReportView } from "./ReportView";

const MERGE_MODES: { value: MergeMode; label: string }[] = [
  { value: "union", label: "Add what is missing" },
  { value: "append", label: "Append" },
  { value: "replace", label: "Replace" },
];

export interface EditReport {
  codeplugId: number;
  report: ConversionReport;
}

/** The open codeplug: its name, what makes another one of it, and all it holds. */
export function CodeplugPane({
  id,
  models,
  model,
  userId,
  codeplugs,
  report,
  onReport,
  refresh,
}: {
  id: number;
  models: readonly RadioModelDescriptor[];
  /** The radio in the bar, which a copy is for unless told otherwise. */
  model: string;
  userId: number;
  codeplugs: readonly CpsCodeplugInfo[];
  report: ConversionReport | null;
  onReport: (edited: EditReport) => void;
  refresh: () => Promise<void>;
}) {
  const codeplug = useQuery(cpsCodeplugQuery(id));
  const save = useSave(refresh);
  const detail = codeplug.data;
  const name = detail?.name ?? codeplugs.find((info) => info.id === id)?.name ?? "";
  return (
    <>
      <header className="flex shrink-0 items-center gap-2 bg-panel px-3 pt-2 pb-1">
        <CommitField
          label="Codeplug name"
          look={TITLE}
          className="-ml-1.5"
          value={name}
          disabled={detail === undefined}
          onCommit={(text) => {
            if (detail !== undefined && text.trim() !== "") {
              save.mutate({ ...detail, name: text.trim() });
            }
          }}
        />
        <span className="mr-auto truncate text-xs text-ink-dim">
          {modelName(models, detail?.model_id)}
        </span>
        <CopyTo
          id={id}
          models={models}
          model={model}
          userId={userId}
          onReport={onReport}
          refresh={refresh}
        />
        <MergeIn
          id={id}
          codeplugs={codeplugs}
          onReport={onReport}
          refresh={async () => {
            await refresh();
            await codeplug.refetch();
          }}
        />
      </header>
      <ReportView report={report} />
      {codeplug.error !== null && <p className={`${ALERT} m-3`}>{codeplug.error.message}</p>}
      {detail !== undefined && (
        <CodeplugView
          key={detail.id}
          codeplug={detail.codeplug}
          models={models}
          modelId={detail.model_id}
          onSave={(next) => save.mutate({ ...detail, codeplug: next })}
        />
      )}
      {detail === undefined && codeplug.error === null && (
        <p className="p-3 text-xs text-ink-dim">Loading the codeplug…</p>
      )}
    </>
  );
}

const TITLE =
  "h-7 min-w-24 max-w-96 field-sizing-content rounded-control border border-transparent " +
  "bg-transparent px-1.5 text-base font-semibold text-ink hover:border-line " +
  "focus-visible:border-accent-dim focus-visible:bg-well focus-visible:outline-none";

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

function CopyTo({
  id,
  models,
  model,
  userId,
  onReport,
  refresh,
}: {
  id: number;
  models: readonly RadioModelDescriptor[];
  model: string;
  userId: number;
  onReport: (edited: EditReport) => void;
  refresh: () => Promise<void>;
}) {
  const [picked, setPicked] = useState("");
  const target = picked === "" ? model : picked;
  const convert = useMutation({
    mutationFn: async () => {
      const { report } = await convertCpsCodeplug(id, {
        target_model_id: target,
        user_id: userId === 0 ? undefined : userId,
        store: true,
      });
      return { codeplugId: id, report };
    },
    onSuccess: async (edited) => {
      onReport(edited);
      await refresh();
    },
    ...failures,
  });
  return (
    <Popover label="Copy" triggerClass={BTN} width="w-64" align="end">
      {(close) => (
        <div className="flex flex-col gap-2.5">
          <Labelled name="Copy to">
            <Select
              label="Target radio model"
              className="w-full"
              value={target}
              options={models.map((entry) => ({ value: entry.id, label: modelLabel(entry) }))}
              onChange={setPicked}
            />
          </Labelled>
          <Button
            type="button"
            className={`${BTN_PRIMARY} justify-center`}
            disabled={target === "" || convert.isPending}
            title="Fits this codeplug to the target radio and stores it as a new one"
            onClick={() => {
              close();
              convert.mutate();
            }}
          >
            Copy for that radio
          </Button>
        </div>
      )}
    </Popover>
  );
}

function MergeIn({
  id,
  codeplugs,
  onReport,
  refresh,
}: {
  id: number;
  codeplugs: readonly CpsCodeplugInfo[];
  onReport: (edited: EditReport) => void;
  refresh: () => Promise<void>;
}) {
  const [picked, setPicked] = useState(0);
  const [mode, setMode] = useState<MergeMode>("union");
  const others = codeplugs.filter((info) => info.id !== id);
  const source = others.some((info) => info.id === picked) ? picked : 0;
  const merge = useMutation({
    mutationFn: async () => {
      const { report } = await mergeCpsCodeplug(id, { source_id: source, mode, parts: [] });
      return { codeplugId: id, report };
    },
    onSuccess: async (edited) => {
      onReport(edited);
      await refresh();
    },
    ...failures,
  });
  return (
    <Popover label="Merge" triggerClass={BTN} width="w-64" align="end">
      {(close) => (
        <div className="flex flex-col gap-2.5">
          <Labelled name="Take entries from">
            <Select
              label="Merge source"
              className="w-full"
              value={source}
              options={[
                { value: 0, label: "Pick a codeplug…" },
                ...others.map((info) => ({ value: info.id, label: info.name })),
              ]}
              onChange={setPicked}
            />
          </Labelled>
          <Labelled name="How">
            <Select
              label="Merge mode"
              className="w-full"
              value={mode}
              options={MERGE_MODES}
              onChange={setMode}
            />
          </Labelled>
          <Button
            type="button"
            className={`${BTN_PRIMARY} justify-center`}
            disabled={source === 0 || merge.isPending}
            onClick={() => {
              close();
              merge.mutate();
            }}
          >
            Merge in
          </Button>
        </div>
      )}
    </Popover>
  );
}

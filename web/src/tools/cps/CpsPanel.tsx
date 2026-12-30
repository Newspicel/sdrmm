import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { ALERT } from "../../components/controls";
import {
  CPS_LIBRARY_KEY,
  cancelCpsJob,
  cpsJobsQuery,
  cpsLibraryQuery,
  cpsPortsQuery,
  identifyRadio,
  radioModelsQuery,
  readRadio,
  writeRadio,
} from "../../lib/api";
import { useLatestFailure } from "../../lib/mutations";
import type { ConversionReport, CpsJob } from "../../lib/types";
import { CodeplugPane, type EditReport } from "./CodeplugPane";
import { anyActive, candidateModels, jobEnded, landedJob, latestJob, surePort } from "./cps";
import { CPS_ACTIONS, failures } from "./failures";
import { GroupPanel } from "./GroupPanel";
import { LibraryPanel, type Opened } from "./LibraryPanel";
import { RadioBar, TransferLine } from "./RadioBar";

const JOB_POLL_MS = 400;

export interface CpsPanelProps {
  /** Beside the port list, for a page that has to ask for a port first. */
  renderPortAction?: (onPort: (port: string) => void, picked: boolean) => ReactNode;
  /** Under the library, for a page that keeps it in files. */
  renderLibraryAction?: (
    selected: number | null,
    onSelect: (id: number | null) => void,
  ) => ReactNode;
}

export function CpsPanel({ renderPortAction, renderLibraryAction }: CpsPanelProps = {}) {
  const models = useQuery(radioModelsQuery()).data?.models ?? [];
  const library = useQuery(cpsLibraryQuery()).data;
  const queryClient = useQueryClient();
  const [userId, setUserId] = useState(0);
  const [picked, setPicked] = useState<Opened | null>(null);
  const [edited, setEdited] = useState<EditReport | null>(null);
  const failure = useLatestFailure(CPS_ACTIONS);
  const radio = useRadio();

  const codeplugs = library?.codeplugs ?? [];
  const first = codeplugs[0];
  const opened = picked ?? (first === undefined ? null : { kind: "codeplug", id: first.id });
  const selected = opened?.kind === "codeplug" ? opened.id : null;
  const select = (id: number | null) => setPicked(id === null ? null : { kind: "codeplug", id });
  const { jobs, job, running } = useJobs(select);

  const refresh = async () => {
    await queryClient.invalidateQueries({ queryKey: CPS_LIBRARY_KEY });
    await jobs.refetch();
  };
  const { identify, read, write, stop } = useTransfers({
    radio,
    userId,
    selected,
    onStart: () => setEdited(null),
    refresh,
  });
  const busy = running || read.isPending || write.isPending;
  const answer = identify.data;

  return (
    <div className="flex h-full min-h-0 overflow-hidden bg-bg">
      <aside className="flex w-60 shrink-0 flex-col border-r border-line bg-panel">
        <LibraryPanel opened={opened} onOpen={setPicked} />
        {renderLibraryAction !== undefined && (
          <div className="border-t border-line p-2">{renderLibraryAction(selected, select)}</div>
        )}
      </aside>
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        <RadioBar
          portAction={renderPortAction?.(radio.onPort, radio.port !== "")}
          choice={{ ...radio, users: library?.users ?? [], userId, onUser: setUserId }}
          busy={busy}
          identifying={identify.isPending}
          answer={
            answer === undefined
              ? null
              : [answer.reported_model, answer.firmware].filter(Boolean).join(" ")
          }
          writes={codeplugs.find(({ id }) => id === selected)?.name ?? null}
          onIdentify={() => identify.mutate()}
          onRead={() => read.mutate()}
          onWrite={() => write.mutate()}
        />
        <TransferLine job={job} onStop={(id) => stop.mutate(id)} />
        {failure !== null && <p className={`${ALERT} m-3`}>{failure.message}</p>}
        {opened?.kind === "group" && library !== undefined && (
          <GroupPanel
            key={opened.id}
            groupId={opened.id}
            library={library}
            models={models}
            port={radio.port}
            busy={busy}
            job={job}
            failures={failures}
            onChanged={refresh}
          />
        )}
        {selected !== null && (
          <CodeplugPane
            key={selected}
            id={selected}
            models={models}
            model={radio.model}
            userId={userId}
            codeplugs={codeplugs}
            report={reportFor(selected, edited, job)}
            onReport={setEdited}
            refresh={refresh}
          />
        )}
        {opened === null && library !== undefined && (
          <NothingOpen files={renderLibraryAction !== undefined} />
        )}
      </div>
    </div>
  );
}

function NothingOpen({ files }: { files: boolean }) {
  return (
    <div className="flex flex-1 flex-col items-center justify-center gap-1 p-6 text-center">
      <h3 className="text-base font-semibold text-ink">No codeplug yet</h3>
      <p className="text-xs text-ink-dim">
        {files ? "Read one off your radio, or open a file." : "Read one off your radio."}
      </p>
    </div>
  );
}

/** The port and the model on it, as picked or as the ports tell. */
function useRadio() {
  const ports = useQuery(cpsPortsQuery()).data?.ports ?? [];
  const models = useQuery(radioModelsQuery()).data?.models;
  const [pickedPort, onPort] = useState<string | null>(null);
  const [pickedModel, onModel] = useState("");
  const port = pickedPort ?? surePort(ports);
  const chosen = ports.find((entry) => entry.port === port) ?? null;
  const offered = useMemo(() => candidateModels(chosen, models ?? []), [chosen, models]);
  const model = pickedModel === "" ? (offered[0]?.id ?? "") : pickedModel;
  return { ports, port, onPort, offered, model, onModel };
}

function useTransfers({
  radio,
  userId,
  selected,
  onStart,
  refresh,
}: {
  radio: { port: string; model: string };
  userId: number;
  selected: number | null;
  onStart: () => void;
  refresh: () => Promise<void>;
}) {
  const { port, model } = radio;
  const user_id = userId === 0 ? undefined : userId;
  const identify = useMutation({
    mutationFn: async () => identifyRadio(model, port),
    ...failures,
  });
  const read = useMutation({
    mutationFn: async () => readRadio({ model_id: model, port, user_id }),
    onMutate: onStart,
    onSuccess: refresh,
    ...failures,
  });
  const write = useMutation({
    mutationFn: async () => {
      if (selected === null) {
        throw new Error("pick a codeplug first");
      }
      return writeRadio({ model_id: model, port, codeplug_id: selected, user_id, confirm: true });
    },
    onMutate: onStart,
    onSuccess: refresh,
    ...failures,
  });
  const stop = useMutation({
    mutationFn: async (id: number) => cancelCpsJob(id),
    onSuccess: refresh,
    ...failures,
  });
  return { identify, read, write, stop };
}

/** A report belongs to the codeplug it was made for, so another one never shows it. */
function reportFor(
  selected: number,
  edited: EditReport | null,
  job: CpsJob | null,
): ConversionReport | null {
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

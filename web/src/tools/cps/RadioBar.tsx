import type { ReactNode } from "react";
import { Button } from "../../components/BaseControls";
import { ConfirmButton } from "../../components/ConfirmButton";
import { BTN, BTN_PRIMARY, BTN_SM, CHIP } from "../../components/controls";
import { Select } from "../../components/Select";
import type { CpsJob, CpsPort, CpsUser, RadioModelDescriptor } from "../../lib/types";
import { describeJob, jobIsActive, jobPercent, modelLabel, portOptions } from "./cps";
import { Labelled } from "./Inspector";

export interface RadioChoice {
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

/** The radio on the cable: which it is, and what goes to and from it. */
export function RadioBar({
  portAction,
  choice,
  busy,
  identifying,
  answer,
  writes,
  onIdentify,
  onRead,
  onWrite,
}: {
  portAction: ReactNode;
  choice: RadioChoice;
  busy: boolean;
  identifying: boolean;
  /** What the radio said it is. */
  answer: string | null;
  /** The name of the codeplug a write sends. */
  writes: string | null;
  onIdentify: () => void;
  onRead: () => void;
  onWrite: () => void;
}) {
  const ready = choice.port !== "" && choice.model !== "" && !busy;
  return (
    <section
      aria-label="Radio"
      className="flex shrink-0 flex-wrap items-end gap-2 bg-panel px-3 pt-2 pb-2.5"
    >
      {portAction}
      <RadioFields {...choice} />
      <Button
        type="button"
        className={BTN}
        disabled={!ready || identifying}
        title="Asks the radio for its model and firmware"
        onClick={onIdentify}
      >
        Identify
      </Button>
      {answer !== null && (
        <span className={CHIP} title="What the radio answered">
          {answer}
        </span>
      )}
      <div className="ml-auto flex items-end gap-2">
        <Button
          type="button"
          className={choice.port === "" ? BTN : BTN_PRIMARY}
          disabled={!ready}
          title="Stores what is on the radio as a new codeplug"
          onClick={onRead}
        >
          Read radio
        </Button>
        <ConfirmButton
          label="Write to radio"
          size="md"
          disabled={!ready || writes === null}
          onConfirm={onWrite}
          title={`Writes ${writes ?? "the open codeplug"}. Reads the radio first, then sends only what differs`}
        />
      </div>
    </section>
  );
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
}: RadioChoice) {
  return (
    <>
      <Labelled name="Port">
        <Select
          label="Serial port"
          className="w-52"
          value={port}
          options={[{ value: "", label: "Pick a port…" }, ...portOptions(ports)]}
          onChange={onPort}
        />
      </Labelled>
      <Labelled name="Radio">
        <Select
          label="Radio model"
          className="w-48"
          value={model}
          options={offered.map((entry) => ({ value: entry.id, label: modelLabel(entry) }))}
          onChange={onModel}
        />
      </Labelled>
      <Labelled name="Operator">
        <Select
          label="Operator"
          className="w-36"
          value={userId}
          options={[
            { value: 0, label: "Leave as read" },
            ...users.map((user) => ({ value: user.id, label: user.callsign ?? user.name })),
          ]}
          onChange={onUser}
        />
      </Labelled>
    </>
  );
}

const JOB_TONE: Partial<Record<CpsJob["state"], string>> = {
  failed: "text-danger",
  done: "text-ok",
};

/** The last transfer, always there so the page never jumps when one starts. */
export function TransferLine({
  job,
  onStop,
}: {
  job: CpsJob | null;
  onStop: (id: number) => void;
}) {
  return (
    <section
      aria-label="Transfer"
      className="relative flex h-7 shrink-0 items-center gap-3 border-b border-line bg-panel px-3"
    >
      <span
        role="status"
        className={`min-w-0 flex-1 truncate font-mono text-2xs ${
          (job && JOB_TONE[job.state]) ?? "text-ink-faint"
        }`}
      >
        {job === null ? "No transfer yet" : describeJob(job)}
      </span>
      {job !== null && jobIsActive(job) && (
        <Button type="button" className={BTN_SM} onClick={() => onStop(job.id)}>
          Stop
        </Button>
      )}
      <div className="absolute inset-x-0 -bottom-px h-0.5">
        {job !== null && jobIsActive(job) && (
          <div
            className="h-full bg-accent transition-[width] duration-200"
            style={{ width: `${jobPercent(job)}%` }}
          />
        )}
      </div>
    </section>
  );
}

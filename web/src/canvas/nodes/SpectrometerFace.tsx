import { Button } from "../../components/BaseControls";
import { ConfirmButton } from "../../components/ConfirmButton";
import { FACE_BTN, FACE_BTN_DANGER, FACE_BTN_GO } from "../../components/controls";
import { DownloadMenu } from "../../components/DownloadMenu";
import { Readout, Readouts } from "../../components/face/Readouts";
import { spectrumFitsUrl } from "../../lib/api";
import { useSkyAction, useSpectrometerStore } from "../../lib/sky";
import type {
  Field,
  NodeAction,
  PatchNode,
  PatchNodeOf,
  SkySpectrum,
  SpectrometerAction,
  SpectrometerStatus,
} from "../../lib/types";
import { useWorkspaceNow } from "../context";
import { patchNode } from "../graph";
import { NodeForm, StatusGrid } from "./NodeForm";
import { FaceBody, FaceFooter, FaceStanding, NodeShell } from "./NodeShell";
import { useUnwired, type Want } from "./needs";
import { levelLabel, spectrumTrace, velocityLabel } from "./skySpectrum";

const NO_READOUTS: readonly Field[] = [];
const WANTS: readonly Want[] = [{ port: "iq" }];
const ACTION = "Spectrometer";
const PLOT_W = 400;
const PLOT_H = 120;

const wrap = (action: SpectrometerAction): NodeAction => ({ action: "spectrometer", with: action });

export function SpectrometerFace({ node }: { node: PatchNode }) {
  if (node.kind !== "spectrometer") {
    return null;
  }
  return <SpectrometerNodeFace node={node} />;
}

function SpectrometerNodeFace({ node }: { node: PatchNodeOf<"spectrometer"> }) {
  const now = useWorkspaceNow();
  const status = useSpectrometerStore((store) => store.byNode[node.id]);
  const { act, pending } = useSkyAction(node.id, ACTION, wrap);
  const unwired = useUnwired(node.id, WANTS);
  const wanted = node.data?.running === true;
  const measured = status?.spectrum != null;
  const run = (running: boolean): void =>
    now().edit((snapshot) => ({
      ...snapshot,
      graph: patchNode(snapshot.graph, node.id, (current) =>
        current.kind === "spectrometer"
          ? { ...current, data: { ...current.data, running } }
          : current,
      ),
    }));
  return (
    <NodeShell node={node} title="Spectrometer" category="tool" live={status?.running === true}>
      <FaceBody>
        <SpectrumPlot spectrum={status?.spectrum ?? null} />
        <NodeForm node={node} />
        <StatusGrid readouts={status?.readouts ?? NO_READOUTS} />
        <Loads status={status} disabled={pending || !measured} act={act} />
        <FaceStanding unwired={unwired} error={status?.error} waiting={status?.waiting} />
      </FaceBody>
      <FaceFooter>
        <DownloadMenu
          label="FITS"
          disabled={!measured}
          choices={[
            {
              label: "This integration",
              href: spectrumFitsUrl(node.id, "shown"),
              hint: "The spectrum as shown",
            },
            {
              label: "Last reading",
              href: spectrumFitsUrl(node.id, "finished"),
              hint: "The last finished integration",
            },
          ]}
        />
        <ConfirmButton
          label="Clear"
          title="Start the integration over"
          disabled={pending || !measured}
          onConfirm={() => act("clear")}
        />
        <Button
          className={wanted ? FACE_BTN_DANGER : FACE_BTN_GO}
          type="button"
          disabled={!wanted && unwired}
          onClick={() => run(!wanted)}
        >
          {wanted ? "Stop" : "Start"}
        </Button>
      </FaceFooter>
    </NodeShell>
  );
}

function held(status: SpectrometerStatus | undefined): string {
  return [status?.reference === true && "Reference", status?.hot === true && "Hot"]
    .filter((load) => load !== false)
    .join(", ");
}

function Loads({
  status,
  disabled,
  act,
}: {
  status: SpectrometerStatus | undefined;
  disabled: boolean;
  act: (action: SpectrometerAction) => void;
}) {
  const loads = held(status);
  return (
    <Readouts>
      <Readout label="Loads">{loads}</Readout>
      <div className="flex flex-wrap justify-end gap-1">
        <Button
          className={FACE_BTN}
          type="button"
          title="Keep this integration as the empty sky"
          disabled={disabled}
          onClick={() => act("reference")}
        >
          Reference
        </Button>
        <Button
          className={FACE_BTN}
          type="button"
          title="Keep this integration as the hot load"
          disabled={disabled}
          onClick={() => act("hot")}
        >
          Hot
        </Button>
        <Button
          className={FACE_BTN_DANGER}
          type="button"
          title="Drop both loads"
          disabled={loads === ""}
          onClick={() => act("forget")}
        >
          Forget
        </Button>
      </div>
    </Readouts>
  );
}

function SpectrumPlot({ spectrum }: { spectrum: SkySpectrum | null }) {
  const trace = spectrum === null ? null : spectrumTrace(spectrum, PLOT_W, PLOT_H);
  const unit = spectrum?.unit ?? "ratio";
  return (
    <div className="shrink-0 border-b border-line font-mono text-2xs text-ink-faint">
      <div className="relative">
        <svg
          role="img"
          aria-label="Spectrum by velocity"
          className="block h-32 w-full bg-ink/5"
          viewBox={`0 0 ${PLOT_W} ${PLOT_H}`}
          preserveAspectRatio="none"
        >
          {trace?.line != null && (
            <rect
              x={trace.line.x}
              y={0}
              width={trace.line.width}
              height={PLOT_H}
              className="fill-accent/10"
            >
              <title>Line window, left out of the baseline</title>
            </rect>
          )}
          {trace?.rest != null && (
            <line
              x1={trace.rest}
              x2={trace.rest}
              y1={0}
              y2={PLOT_H}
              className="stroke-line-strong"
              strokeDasharray="2 3"
              vectorEffect="non-scaling-stroke"
            />
          )}
          {trace !== null && (
            <path
              d={trace.path}
              fill="none"
              className="stroke-accent"
              strokeWidth={1.25}
              strokeLinejoin="round"
              vectorEffect="non-scaling-stroke"
            />
          )}
        </svg>
        <span className="absolute top-0.5 left-1">
          {trace === null ? "" : levelLabel(trace.high, unit)}
        </span>
        <span className="absolute bottom-0.5 left-1">
          {trace === null ? "" : levelLabel(trace.low, unit)}
        </span>
      </div>
      <div className="flex h-4 items-center justify-between px-1">
        <span>{trace === null ? "" : velocityLabel(trace.from)}</span>
        <span title="Velocities against the local standard of rest, or against the antenna">
          {spectrum === null ? "" : spectrum.lsr ? "LSR" : "Topocentric"}
        </span>
        <span>{trace === null ? "" : velocityLabel(trace.to)}</span>
      </div>
    </div>
  );
}

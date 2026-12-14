import { ConfirmButton } from "../../components/ConfirmButton";
import { DownloadMenu } from "../../components/DownloadMenu";
import { skyMapFitsUrl } from "../../lib/api";
import { useSkyAction, useSkyMapStore } from "../../lib/sky";
import type {
  Field,
  NodeAction,
  PatchNode,
  SkyFrame,
  SkyMapAction,
  SkyMapCell,
  SkyMapParams,
} from "../../lib/types";
import { useWorkspaceSelect } from "../context";
import { NodeForm, nodeSettings, StatusGrid } from "./NodeForm";
import { FaceBody, FaceFooter, FaceStanding, NodeShell } from "./NodeShell";
import { useUnwired, type Want } from "./needs";
import {
  cellRect,
  cellTitle,
  longitudeTicks,
  meridians,
  parallels,
  SKY_HEIGHT,
  SKY_WIDTH,
  valueSpan,
} from "./skyMap";
import { heatColor } from "./skyScan";

const NO_READOUTS: readonly Field[] = [];
const NO_CELLS: readonly SkyMapCell[] = [];
const WANTS: readonly Want[] = [{ port: "events" }];
const ACTION = "Sky map";

const wrap = (action: SkyMapAction): NodeAction => ({ action: "sky_map", with: action });

export function SkyMapFace({ node }: { node: PatchNode }) {
  const catalog = useWorkspaceSelect((workspace) => workspace.context.catalog);
  const status = useSkyMapStore((store) => store.byNode[node.id]);
  const { act, pending } = useSkyAction(node.id, ACTION, wrap);
  const unwired = useUnwired(node.id, WANTS);
  if (node.kind !== "sky_map") {
    return null;
  }
  const settings = nodeSettings(catalog, node) as SkyMapParams | null;
  const cells = status?.cells ?? NO_CELLS;
  const empty = (status?.readings ?? 0) === 0;
  return (
    <NodeShell node={node} title="Sky map" category="output">
      <FaceBody>
        <SkyChart
          frame={status?.frame ?? settings?.frame ?? "galactic"}
          cell_deg={status?.cell_deg ?? settings?.cell_deg ?? 5}
          unit={status?.unit ?? ""}
          cells={cells}
        />
        <NodeForm node={node} />
        <StatusGrid readouts={status?.readouts ?? NO_READOUTS} />
        <FaceStanding unwired={unwired} error={status?.error} waiting={status?.waiting} />
      </FaceBody>
      <FaceFooter>
        <DownloadMenu
          label="FITS"
          disabled={cells.length === 0}
          choices={[{ label: "Map", href: skyMapFitsUrl(node.id), hint: "The map as shown" }]}
        />
        <ConfirmButton
          label="Clear"
          title="Forget every reading"
          disabled={pending || empty}
          onConfirm={() => act("clear")}
        />
      </FaceFooter>
    </NodeShell>
  );
}

function SkyChart({
  frame,
  cell_deg,
  unit,
  cells,
}: {
  frame: SkyFrame;
  cell_deg: number;
  unit: string;
  cells: readonly SkyMapCell[];
}) {
  const span = valueSpan(cells);
  return (
    <div className="shrink-0 border-b border-line font-mono text-2xs text-ink-faint">
      <svg
        role="img"
        aria-label={
          frame === "equatorial"
            ? "Sky by right ascension and declination"
            : "Sky by galactic longitude and latitude"
        }
        className="block w-full bg-ink/5"
        viewBox={`0 0 ${SKY_WIDTH} ${SKY_HEIGHT}`}
      >
        {span !== null &&
          cells.map((cell) => {
            const rect = cellRect(cell, cell_deg);
            return (
              <rect
                key={`${cell.longitude_deg}:${cell.latitude_deg}`}
                x={rect.x}
                y={rect.y}
                width={rect.size}
                height={rect.size}
                fill={heatColor(cell.value, span)}
              >
                <title>{cellTitle(cell, frame, unit)}</title>
              </rect>
            );
          })}
        {meridians().map((x) => (
          <line
            key={`m:${x}`}
            x1={x}
            x2={x}
            y1={0}
            y2={SKY_HEIGHT}
            className="stroke-line"
            vectorEffect="non-scaling-stroke"
          />
        ))}
        {parallels().map((y) => (
          <line
            key={`p:${y}`}
            x1={0}
            x2={SKY_WIDTH}
            y1={y}
            y2={y}
            className="stroke-line"
            vectorEffect="non-scaling-stroke"
          />
        ))}
      </svg>
      <div className="flex h-4 items-center justify-between px-1">
        {longitudeTicks(frame).map((tick, index) => (
          <span key={`${index}:${tick}`}>{tick}</span>
        ))}
      </div>
    </div>
  );
}

import { useQuery } from "@tanstack/react-query";
import { type Dispatch, type SetStateAction, useMemo, useRef, useState } from "react";
import { Button } from "../../components/BaseControls";
import { flattenLanes, serviceFill, spansIn } from "../../components/bandPlan";
import { ConfirmButton } from "../../components/ConfirmButton";
import { FACE_BTN } from "../../components/controls";
import { DownloadMenu } from "../../components/DownloadMenu";
import { Readout, Readouts } from "../../components/face/Readouts";
import { formatHz } from "../../components/format";
import { FULL_VIEW, isFullView, type SpectrumView, viewWidth } from "../../components/spectrumView";
import { atlasCsvUrl } from "../../lib/api";
import { atlasEmittersQuery, atlasPanoramaQuery, useAtlasStore } from "../../lib/atlas";
import { useSkyAction } from "../../lib/sky";
import type {
  AtlasAction,
  AtlasPanorama,
  BandPlan,
  Emitter,
  Field,
  NodeAction,
  PatchNode,
} from "../../lib/types";
import { useBandPlan } from "../../lib/useBandPlan";
import { useSettled } from "../../lib/useSettled";
import { formatTime } from "../../sinks/values";
import { useNodeRemembered } from "../useNodeRemembered";
import { useAtlasGesture } from "./atlasGesture";
import {
  BUSY_H,
  busyBins,
  CAP_H,
  hzView,
  leastShare,
  levelSpan,
  MAP_H,
  MAP_W,
  MARK_TONE,
  marksIn,
  presence,
  shareView,
  tickMarks,
  tracePath,
  type View,
} from "./atlasMap";
import { NodeForm, StatusGrid } from "./NodeForm";
import { FaceBody, FaceFooter, FaceStanding, NodeShell } from "./NodeShell";
import { useUnwired, type Want } from "./needs";
import { isSpectrumView } from "./scopeDisplay";

const NO_READOUTS: readonly Field[] = [];
const NO_EMITTERS: readonly Emitter[] = [];
const WANTS: readonly Want[] = [{ port: "events" }];
const ACTION = "Atlas";
const BAND_H = 14;
const LABEL_MIN = 0.07;
const PLOT_H = MAP_H - BUSY_H;
const LABEL_EDGE = 0.03;
const SETTLE_MS = 120;
const LIVE = new Set(["sweeping", "learning", "watching"]);

const wrap = (action: AtlasAction): NodeAction => ({ action: "atlas", with: action });

export function AtlasFace({ node }: { node: PatchNode }) {
  const status = useAtlasStore((store) => store.byNode[node.id]);
  const { act, pending } = useSkyAction(node.id, ACTION, wrap);
  const unwired = useUnwired(node.id, WANTS);
  const { plan } = useBandPlan();
  const [shown, setShown] = useNodeRemembered(node.id, "atlasView", FULL_VIEW, isSpectrumView);
  const asked = useSettled(shown, SETTLE_MS);
  const [picked, setPicked] = useState<number | null>(null);
  const startHz = status?.start_hz ?? null;
  const stopHz = status?.stop_hz ?? null;
  const band = startHz !== null && stopHz !== null && stopHz > startHz ? { startHz, stopHz } : null;
  const askedHz = band === null ? null : hzView(band, asked);
  const emitters =
    useQuery(atlasEmittersQuery(node.id, status?.revision ?? null)).data?.emitters ?? NO_EMITTERS;
  const panorama =
    useQuery(
      atlasPanoramaQuery(
        node.id,
        status?.sweeps ?? null,
        askedHz?.startHz ?? null,
        askedHz?.stopHz ?? null,
      ),
    ).data ?? null;
  if (node.kind !== "atlas") {
    return null;
  }
  const chosen = emitters.find((emitter) => emitter.id === picked) ?? null;
  return (
    <NodeShell
      node={node}
      title="Atlas"
      category="tool"
      live={status !== undefined && LIVE.has(status.phase)}
    >
      <FaceBody>
        <AtlasMap
          band={band}
          shown={shown}
          onShown={setShown}
          panorama={panorama}
          emitters={emitters}
          plan={plan}
          picked={picked}
          onPick={setPicked}
        />
        <Picked emitter={chosen} disabled={pending} act={act} />
        <NodeForm node={node} />
        <StatusGrid readouts={status?.readouts ?? NO_READOUTS} />
        <FaceStanding unwired={unwired} error={status?.error} waiting={status?.waiting} />
      </FaceBody>
      <FaceFooter>
        <DownloadMenu
          label="CSV"
          disabled={emitters.length === 0}
          choices={[
            { label: "Signals", href: atlasCsvUrl(node.id), hint: "Every signal it keeps" },
          ]}
        />
        <ConfirmButton
          label="Clear"
          title="Forget every signal and the band"
          disabled={pending || (status?.round ?? 0) === 0}
          onConfirm={() => act("clear")}
        />
      </FaceFooter>
    </NodeShell>
  );
}

/** The band as a picture: who may use it, what it carried, how often, and every signal kept. */
export function AtlasMap({
  band,
  shown,
  onShown,
  panorama,
  emitters,
  plan,
  picked,
  onPick,
}: {
  band: View | null;
  shown: SpectrumView;
  onShown: Dispatch<SetStateAction<SpectrumView>>;
  panorama: AtlasPanorama | null;
  emitters: readonly Emitter[];
  plan: BandPlan | null;
  picked: number | null;
  onPick: (id: number) => void;
}) {
  const plotRef = useRef<HTMLDivElement | null>(null);
  const gesture = useAtlasGesture({
    plotRef,
    view: shown,
    setView: onShown,
    least: band === null ? 1 : leastShare(band),
  });
  const view = band === null ? null : hzView(band, shown);
  const ticks = band === null ? [] : tickMarks(band, shown);
  const span = levelSpan(panorama);
  const drawn = view !== null && panorama !== null && span !== null;
  const zoom = 1 / viewWidth(shown);
  return (
    <div className="shrink-0 border-b border-line font-mono text-2xs text-ink-faint">
      <Allocations
        view={view}
        plan={plan}
        onShow={(next) => band !== null && onShown(shareView(band, next))}
      />
      <div
        ref={plotRef}
        className={`relative ${gesture.active ? "nodrag nopan touch-none" : ""} ${
          gesture.panning ? "cursor-grabbing" : ""
        }`}
        onPointerDown={gesture.onPointerDown}
        onPointerMove={gesture.onPointerMove}
        onPointerUp={gesture.onPointerUp}
        onPointerCancel={gesture.onPointerUp}
        onDoubleClick={gesture.onDoubleClick}
      >
        <svg
          role="img"
          aria-label="Band by frequency"
          className="block w-full bg-ink/5"
          viewBox={`0 0 ${MAP_W} ${MAP_H}`}
          preserveAspectRatio="none"
        >
          {ticks.map((tick) => (
            <line
              key={tick.label}
              x1={tick.at * MAP_W}
              x2={tick.at * MAP_W}
              y1={0}
              y2={PLOT_H}
              className="stroke-line"
              vectorEffect="non-scaling-stroke"
            />
          ))}
          {drawn && (
            <>
              <path
                d={tracePath(panorama.hold, panorama, view, span)}
                fill="none"
                className="stroke-ink-faint"
                vectorEffect="non-scaling-stroke"
              >
                <title>Peak of every round</title>
              </path>
              <path
                d={tracePath(panorama.latest, panorama, view, span)}
                fill="none"
                className="stroke-accent"
                vectorEffect="non-scaling-stroke"
              >
                <title>Newest round</title>
              </path>
              {busyBins(panorama, view).map((bin) => (
                <rect
                  key={bin.x}
                  x={bin.x}
                  y={PLOT_H}
                  width={bin.width}
                  height={BUSY_H}
                  className="fill-accent"
                  opacity={bin.share}
                >
                  <title>{`Busy in ${Math.round(bin.share * 100)} % of rounds`}</title>
                </rect>
              ))}
            </>
          )}
          {view !== null &&
            marksIn(emitters, view).map(({ emitter, x, width }) => (
              <SignalMark
                key={emitter.id}
                emitter={emitter}
                x={x}
                width={width}
                picked={emitter.id === picked}
                onPick={onPick}
              />
            ))}
        </svg>
        {!isFullView(shown) && (
          <div data-plot-chrome className="absolute left-1 top-1">
            <Button
              className={FACE_BTN}
              type="button"
              title="Show the whole band"
              onClick={() => onShown(FULL_VIEW)}
            >
              {zoom.toFixed(zoom < 10 ? 1 : 0)}× · reset
            </Button>
          </div>
        )}
      </div>
      <div className="relative h-4 overflow-hidden">
        {ticks
          .filter((tick) => tick.at >= LABEL_EDGE && tick.at <= 1 - LABEL_EDGE)
          .map((tick) => (
            <span
              key={tick.label}
              className="absolute top-0 -translate-x-1/2"
              style={{ left: `${tick.at * 100}%` }}
            >
              {tick.label}
            </span>
          ))}
      </div>
    </div>
  );
}

/** One signal: as wide as it is on the air, capped in the colour of its state. */
function SignalMark({
  emitter,
  x,
  width,
  picked,
  onPick,
}: {
  emitter: Emitter;
  x: number;
  width: number;
  picked: boolean;
  onPick: (id: number) => void;
}) {
  const tone = MARK_TONE[emitter.state];
  const gone = emitter.state === "gone";
  const outline = picked ? "stroke-ink" : gone ? "stroke-ink-faint" : "";
  return (
    <g className="cursor-pointer" onClick={() => onPick(emitter.id)}>
      <rect
        x={x}
        y={0}
        width={width}
        height={PLOT_H}
        className={`${tone.body} ${outline}`}
        strokeWidth={picked ? 2 : undefined}
        strokeDasharray={gone && !picked ? "4 3" : undefined}
        vectorEffect="non-scaling-stroke"
      />
      <rect x={x} y={0} width={width} height={CAP_H} className={tone.cap} />
      <title>{`${emitter.label} · ${formatHz(emitter.frequency_hz)} · ${emitter.state}`}</title>
    </g>
  );
}

function Allocations({
  view,
  plan,
  onShow,
}: {
  view: View | null;
  plan: BandPlan | null;
  onShow: (view: View) => void;
}) {
  const spans = useMemo(() => {
    if (plan === null || view === null) {
      return [];
    }
    const width = view.stopHz - view.startHz;
    return flattenLanes(plan.lanes.map((lane) => spansIn(plan, lane, view.startHz, width)));
  }, [plan, view]);
  return (
    <div className="relative border-b border-line/60" style={{ height: `${BAND_H}px` }}>
      {spans.map((span) => (
        <Button
          key={`${span.allocation.id}:${span.left}`}
          type="button"
          title={`${span.allocation.name}: show this band`}
          className={`absolute inset-y-0 cursor-pointer overflow-hidden text-left ${serviceFill(span.allocation.service)}`}
          style={{ left: `${span.left * 100}%`, width: `${span.width * 100}%` }}
          onClick={() =>
            onShow({ startHz: span.allocation.start_hz, stopHz: span.allocation.stop_hz })
          }
        >
          {span.width >= LABEL_MIN && (
            <span className="block truncate px-1 text-ink">{span.allocation.name}</span>
          )}
        </Button>
      ))}
    </div>
  );
}

function Picked({
  emitter,
  disabled,
  act,
}: {
  emitter: Emitter | null;
  disabled: boolean;
  act: (action: AtlasAction) => void;
}) {
  return (
    <Readouts columns="fit">
      <Readout label="Signal">{emitter?.label}</Readout>
      <Readout label="Frequency">{emitter && formatHz(emitter.frequency_hz)}</Readout>
      <Readout label="Width">{emitter && formatHz(emitter.bandwidth_hz)}</Readout>
      <Readout label="SNR">{emitter && `${emitter.snr_db.toFixed(0)} dB`}</Readout>
      <Readout label="On" title="Share of rounds it was found in">
        {emitter && `${Math.round(presence(emitter) * 100)} %`}
      </Readout>
      <Readout label="State">{emitter?.state}</Readout>
      <Readout label="Seen">{emitter && formatTime(emitter.last_seen)}</Readout>
      <div className="flex justify-end gap-1">
        <Button
          className={FACE_BTN}
          type="button"
          title="Take this signal as known"
          disabled={disabled || emitter === null || emitter.known === true}
          onClick={() => emitter && act({ know: { id: emitter.id } })}
        >
          Know
        </Button>
        <Button
          className={FACE_BTN}
          type="button"
          title="Drop this signal. Seen again, it is new"
          disabled={disabled || emitter === null}
          onClick={() => emitter && act({ forget: { id: emitter.id } })}
        >
          Forget
        </Button>
      </div>
    </Readouts>
  );
}

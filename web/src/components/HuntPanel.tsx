import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { HuntSweep } from "../canvas/nodes/HuntSweep";
import { FaceBody, FaceFooter } from "../canvas/nodes/NodeShell";
import { nodeAction, STATE_KEY } from "../lib/api";
import { type Clicker, startClicker } from "../lib/geiger";
import { useHuntStore } from "../lib/hunt";
import { clearAction, flagAction } from "../lib/refusals";
import type { HuntAction, HuntStatus } from "../lib/types";
import { Button } from "./BaseControls";
import { FACE_BTN, FACE_BTN_DANGER } from "./controls";
import { FaceFault } from "./face/Fault";
import { Readout, Readouts } from "./face/Readouts";
import { FaceStats, Stat } from "./face/Stats";
import {
  formatHuntDb,
  formatStrength,
  type HuntTarget,
  huntedHz,
  huntRefusal,
  liveHunt,
  TREND_LABEL,
  type Trend,
  trend,
} from "./hunt";
import { formatMhz } from "./scanner";

export const HUNT_ACTION = "Hunt";
export const SWEEP_ACTION = "Sweep";
export const MARK_ACTION = "Mark";

export interface HuntPanelProps {
  node: string;
  target: HuntTarget | null;
  unwired: boolean;
  scanning: boolean;
  clicks: boolean;
  positionWired: boolean;
}

function useClicks(running: boolean, clicks: boolean, strength: number): void {
  const clicker = useRef<Clicker | null>(null);
  useEffect(() => {
    if (!running || !clicks) {
      clicker.current?.stop();
      clicker.current = null;
      return;
    }
    clicker.current ??= startClicker();
    return () => {
      clicker.current?.stop();
      clicker.current = null;
    };
  }, [running, clicks]);
  useEffect(() => {
    clicker.current?.setStrength(strength);
  }, [strength]);
}

function useHuntActions(node: string) {
  const queryClient = useQueryClient();
  const forgetLive = useHuntStore((s) => s.forget);
  const invalidate = (): void => void queryClient.invalidateQueries({ queryKey: STATE_KEY });
  const hunt = (action: HuntAction) => (_target: HuntTarget) =>
    nodeAction(node, { action: "hunt", with: action });
  const start = useMutation({
    mutationFn: hunt("start"),
    onSuccess: () => clearAction(node, HUNT_ACTION),
    onError: (error) => flagAction(node, HUNT_ACTION, error),
    onSettled: invalidate,
  });
  const stop = useMutation({
    mutationFn: hunt("stop"),
    onSuccess: () => {
      clearAction(node, HUNT_ACTION);
      forgetLive([node]);
    },
    onError: (error) => flagAction(node, HUNT_ACTION, error),
    onSettled: invalidate,
  });
  const turn = useMutation({
    mutationFn: hunt("sweep"),
    onSuccess: () => clearAction(node, SWEEP_ACTION),
    onError: (error) => flagAction(node, SWEEP_ACTION, error),
    onSettled: invalidate,
  });
  const mark = useMutation({
    mutationFn: hunt("mark"),
    onSuccess: () => clearAction(node, MARK_ACTION),
    onError: (error) => flagAction(node, MARK_ACTION, error),
  });
  const busy = start.isPending || stop.isPending || turn.isPending || mark.isPending;
  return { start, stop, turn, mark, busy };
}

export function HuntPanel({
  node,
  target,
  unwired,
  scanning,
  clicks,
  positionWired,
}: HuntPanelProps) {
  const pushed = useHuntStore((s) => s.byNode[node]);
  const status = liveHunt(target?.set ?? null, node, pushed);
  useClicks(status !== null, clicks, status?.strength ?? 0);
  const actions = useHuntActions(node);
  const refusal = huntRefusal(target, scanning);
  const blocked = target === null || unwired || actions.busy || refusal !== null;
  return (
    <>
      <FaceBody>
        {!unwired && status !== null && target !== null ? (
          <>
            <HuntReading status={status} target={target} />
            {positionWired && (
              <HuntSweep
                sweep={status.sweep ?? null}
                busy={actions.busy}
                onSweep={() => actions.turn.mutate(target)}
                onEnd={() => actions.start.mutate(target)}
                onMark={() => actions.mark.mutate(target)}
              />
            )}
          </>
        ) : (
          <>
            <IdleReading target={unwired ? null : target} />
            {!unwired && refusal !== null && (
              <FaceFault message={refusal.label} detail={refusal.title} />
            )}
          </>
        )}
        {!unwired && status?.error != null && <FaceFault message={status.error} />}
      </FaceBody>
      <FaceFooter>
        <HuntStats status={status} />
        {status !== null && target !== null ? (
          <Button
            type="button"
            className={FACE_BTN_DANGER}
            disabled={actions.busy}
            onClick={() => actions.stop.mutate(target)}
          >
            Stop hunt
          </Button>
        ) : (
          <>
            {positionWired && (
              <Button
                type="button"
                className={FACE_BTN}
                title="Turn slowly all the way round"
                disabled={blocked}
                onClick={() => target !== null && actions.turn.mutate(target)}
              >
                Sweep
              </Button>
            )}
            <Button
              type="button"
              className={FACE_BTN}
              disabled={blocked}
              onClick={() => target !== null && actions.start.mutate(target)}
            >
              Start hunt
            </Button>
          </>
        )}
      </FaceFooter>
    </>
  );
}

function HuntMeter({ strength, heading }: { strength: number; heading: Trend }) {
  return (
    <div className="p-2">
      <div
        className="relative h-3 overflow-hidden rounded-full bg-panel-2"
        role="meter"
        aria-label="Distance to the transmitter"
        aria-valuenow={Math.round(strength * 100)}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuetext={TREND_LABEL[heading]}
      >
        <div
          className={`absolute inset-y-0 left-0 rounded-full transition-[width] duration-100 ${
            heading === "closing" || heading === "steady" ? "bg-accent" : "bg-accent-dim"
          }`}
          style={{ width: `${strength * 100}%` }}
        />
      </div>
    </div>
  );
}

function HuntReading({ status, target }: { status: HuntStatus; target: HuntTarget }) {
  const heading = trend(status);
  return (
    <>
      <HuntMeter strength={status.strength ?? 0} heading={heading} />
      <Readouts ruled={false}>
        <Readout label="Hunting">{formatMhz(huntedHz(status, target.channel))}</Readout>
        <Readout label="Trend">
          <span className={heading === "closing" ? "text-accent" : ""}>{TREND_LABEL[heading]}</span>
        </Readout>
        <Readout label="Strength">{formatStrength(status)}</Readout>
        <Readout label="Level">{formatHuntDb(status.level_db)}</Readout>
        <Readout label="Smoothed">{formatHuntDb(status.smooth_db)}</Readout>
        <Readout label="Walked">
          {formatHuntDb(status.floor_db)} → {formatHuntDb(status.best_db)}
        </Readout>
      </Readouts>
    </>
  );
}

/** The reading before a hunt runs: an empty meter and blank rows, so the face keeps its shape. */
function IdleReading({ target }: { target: HuntTarget | null }) {
  return (
    <>
      <HuntMeter strength={0} heading="waiting" />
      <Readouts ruled={false}>
        <Readout label="Hunting">
          {target === null
            ? null
            : `${target.channel.settings.params.type} at ${formatMhz(huntedHz(null, target.channel))}`}
        </Readout>
        <Readout label="Trend">{null}</Readout>
        <Readout label="Strength">{null}</Readout>
        <Readout label="Level">{null}</Readout>
        <Readout label="Smoothed">{null}</Readout>
        <Readout label="Walked">{null}</Readout>
      </Readouts>
    </>
  );
}

function HuntStats({ status }: { status: HuntStatus | null }) {
  const poseDrops = status?.pose_drops ?? 0;
  return (
    <FaceStats>
      <Stat label="Readings" title="Level readings taken">
        {status?.readings ?? 0}
      </Stat>
      {poseDrops > 0 && (
        <Stat label="Pose drops" title="Poses refused, the queue was full" tone="danger">
          {poseDrops}
        </Stat>
      )}
    </FaceStats>
  );
}

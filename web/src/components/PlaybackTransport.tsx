import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Pause, Play, RotateCcw, Square } from "lucide-react";
import { type ReactNode, useLayoutEffect, useState } from "react";
import { nodeAction, STATE_KEY } from "../lib/api";
import type { DeviceSet, PlaybackAction, PlaybackStatus } from "../lib/types";
import { useDevicePatch } from "../lib/useDevicePatch";
import { Button } from "./BaseControls";
import { ICON_BTN } from "./controls";
import { Icon } from "./Icon";
import {
  formatClock,
  isLooping,
  LOOP_SETTING,
  playbackPositionAt,
  samplesToSeconds,
} from "./playback";
import { Slider } from "./Slider";

const TICK_MS = 200;

/** A recording's transport: its radio carries the loop. */
export function PlaybackTransport({
  node,
  set,
  status,
}: {
  node: string;
  set: DeviceSet;
  status: PlaybackStatus;
}) {
  const { applyPatch } = useDevicePatch();
  const looping = isLooping(set);
  return (
    <Transport
      node={node}
      status={status}
      sampleRate={set.settings.sample_rate ?? 0}
      looping={looping}
    >
      <Button
        type="button"
        className={ICON_BTN}
        aria-label="Loop"
        aria-pressed={looping}
        title={looping ? "Looping: replays from the start" : "Plays once, then holds silent"}
        onClick={() => applyPatch(node, { extra: [{ name: LOOP_SETTING, value: !looping }] })}
      >
        <Icon glyph={RotateCcw} />
      </Button>
    </Transport>
  );
}

/** Play, stop and seek of a node that plays a file, with `children` beside its buttons. */
export function Transport({
  node,
  status,
  sampleRate,
  looping,
  disabled = false,
  children,
}: {
  node: string;
  status: PlaybackStatus;
  sampleRate: number;
  looping: boolean;
  disabled?: boolean;
  children?: ReactNode;
}) {
  const queryClient = useQueryClient();

  const drive = useMutation({
    mutationFn: ({ action, position }: { action: PlaybackAction; position?: number }) =>
      nodeAction(node, {
        action: "playback",
        with: position === undefined ? { action } : { action, position_samples: position },
      }),
    onSettled: () => void queryClient.invalidateQueries({ queryKey: STATE_KEY }),
  });

  return (
    <div className="flex items-center gap-2 border-b border-line p-2">
      <Button
        type="button"
        className={ICON_BTN}
        aria-label={status.paused ? "Play" : "Pause"}
        aria-pressed={!status.paused}
        disabled={disabled}
        title={status.paused ? "Play" : "Pause"}
        onClick={() => drive.mutate({ action: status.paused ? "play" : "pause" })}
      >
        <Icon glyph={status.paused ? Play : Pause} />
      </Button>
      <Button
        type="button"
        className={ICON_BTN}
        aria-label="Stop"
        disabled={disabled}
        title="Stop and return to the start"
        onClick={() => drive.mutate({ action: "stop" })}
      >
        <Icon glyph={Square} />
      </Button>
      {children}
      <Playhead
        status={status}
        sampleRate={sampleRate}
        looping={looping}
        disabled={disabled}
        onSeek={(position) => drive.mutate({ action: "seek", position })}
      />
    </div>
  );
}

/** The slider and the clock, apart from the buttons so only they redraw as the file plays. */
export function Playhead({
  status,
  sampleRate,
  looping,
  disabled,
  onSeek,
}: {
  status: PlaybackStatus;
  sampleRate: number;
  looping: boolean;
  disabled: boolean;
  onSeek: (position: number) => void;
}) {
  const [scrub, setScrub] = useState<number | null>(null);
  const live = useLivePosition(status, sampleRate, looping);
  const position = scrub ?? live;
  return (
    <>
      <Slider
        label="Playback position"
        disabled={disabled}
        className="min-w-0 flex-1"
        value={Math.round(position)}
        min={0}
        max={Math.max(1, status.total_samples)}
        onChange={setScrub}
        onCommit={(target) => {
          setScrub(null);
          onSeek(target);
        }}
      />
      <span className="shrink-0 font-mono text-2xs tabular-nums text-ink-dim">
        {formatClock(samplesToSeconds(position, sampleRate))}
        {" / "}
        {formatClock(samplesToSeconds(status.total_samples, sampleRate))}
      </span>
    </>
  );
}

/** Counts on from each reported position. No timer runs while paused, nor a tick while hidden. */
function useLivePosition(status: PlaybackStatus, sampleRate: number, looping: boolean): number {
  const { position_samples: position, paused } = status;
  const [clock, setClock] = useState({ position, elapsedMs: 0 });

  useLayoutEffect(() => {
    const since = Date.now();
    const tick = (): void => {
      if (!document.hidden) {
        setClock({ position, elapsedMs: Date.now() - since });
      }
    };
    tick();
    if (paused) {
      return;
    }
    const timer = setInterval(tick, TICK_MS);
    document.addEventListener("visibilitychange", tick);
    return () => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", tick);
    };
  }, [position, paused]);

  const elapsedMs = clock.position === position ? clock.elapsedMs : 0;
  return playbackPositionAt(status, elapsedMs, sampleRate, looping);
}

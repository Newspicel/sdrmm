import { type QueryClient, useMutation, useQueryClient } from "@tanstack/react-query";
import { useLayoutEffect, useRef } from "react";
import { followOffset } from "../components/converter";
import { patchNodeDevice, STATE_KEY } from "./api";
import { cachedRadio } from "./nodeCache";
import type { DeviceSettings, StateSnapshot, StreamScope, StreamSettings } from "./types";

export function mergeSettings(current: DeviceSettings, delta: DeviceSettings): DeviceSettings {
  const next: DeviceSettings = { ...current };
  if (delta.center_hz != null) {
    next.center_hz = delta.center_hz;
  }
  if (delta.tuning != null) {
    next.tuning = delta.tuning;
  }
  if (delta.sample_rate != null) {
    next.sample_rate = delta.sample_rate;
  }
  if (delta.ppm != null) {
    next.ppm = delta.ppm;
  }
  if (delta.offset_hz != null) {
    next.offset_hz = delta.offset_hz;
  }
  if (delta.antenna != null) {
    next.antenna = delta.antenna;
  }
  if (delta.bandwidth != null) {
    next.bandwidth = delta.bandwidth;
  }
  if (delta.dc_block != null) {
    next.dc_block = delta.dc_block;
  }
  if (delta.bias_tee != null) {
    next.bias_tee = delta.bias_tee;
  }
  if (delta.rx_inputs != null) {
    next.rx_inputs = delta.rx_inputs;
  }
  if (delta.agc != null) {
    next.agc = delta.agc;
  }
  if (delta.gains) {
    next.gains = mergeByKey(current.gains, delta.gains, (g) => g.stage);
  }
  if (delta.extra) {
    next.extra = mergeByKey(current.extra, delta.extra, (e) => e.name);
  }
  if (delta.streams) {
    next.streams = mergeStreams(current.streams, delta.streams);
  }
  return next;
}

function mergeStreams(
  current: StreamSettings[] | undefined,
  delta: readonly StreamSettings[],
): StreamSettings[] {
  const merged = [...(current ?? [])];
  for (const entry of delta) {
    const at = merged.findIndex((existing) => existing.stream === entry.stream);
    const existing = merged[at];
    if (existing === undefined) {
      merged.push(entry);
      continue;
    }
    merged[at] = {
      ...existing,
      ...(entry.center_hz != null ? { center_hz: entry.center_hz } : {}),
      ...(entry.tuning != null ? { tuning: entry.tuning } : {}),
      ...(entry.agc != null ? { agc: entry.agc } : {}),
      ...(entry.antenna != null ? { antenna: entry.antenna } : {}),
      ...(entry.gains ? { gains: mergeByKey(existing.gains, entry.gains, (g) => g.stage) } : {}),
    };
  }
  return merged;
}

export function forStream(
  settings: DeviceSettings,
  index: number,
  scope: StreamScope | undefined,
): DeviceSettings {
  const { streams, ...resolved } = settings;
  const overrides = streams?.find((entry) => entry.stream === index);
  if (overrides === undefined || scope === undefined) {
    return resolved;
  }
  if (scope.tuning === true && overrides.center_hz != null) {
    resolved.center_hz = overrides.center_hz;
  }
  if (scope.tuning === true && overrides.tuning != null) {
    resolved.tuning = overrides.tuning;
  }
  if (scope.gain === true && overrides.gains) {
    resolved.gains = mergeByKey(resolved.gains, overrides.gains, (g) => g.stage);
  }
  if (scope.antenna === true && overrides.antenna != null) {
    resolved.antenna = overrides.antenna;
  }
  if (scope.agc === true && overrides.agc != null) {
    resolved.agc = overrides.agc;
  }
  return resolved;
}

function mergeByKey<T>(current: T[] | undefined, delta: T[], key: (item: T) => string): T[] {
  const merged = [...(current ?? [])];
  for (const item of delta) {
    const at = merged.findIndex((existing) => key(existing) === key(item));
    if (at >= 0) {
      merged[at] = item;
    } else {
      merged.push(item);
    }
  }
  return merged;
}

export interface PatchQueueHooks {
  /** Shows a radio's waiting change again, since state read meanwhile lacks it. */
  show: (node: string, waiting: DeviceSettings) => void;
  /** A radio has nothing left to send. */
  drained: (node: string) => void;
}

const QUIET: PatchQueueHooks = { show: () => undefined, drained: () => undefined };

export function createPatchQueue(
  send: (node: string, settings: DeviceSettings) => Promise<unknown>,
  hooks: PatchQueueHooks = QUIET,
): (node: string, delta: DeviceSettings) => void {
  const waiting = new Map<string, DeviceSettings>();
  const inFlight = new Set<string>();

  const run = (node: string): void => {
    const settings = waiting.get(node);
    if (settings === undefined) {
      inFlight.delete(node);
      hooks.drained(node);
      return;
    }
    waiting.delete(node);
    inFlight.add(node);
    void send(node, settings)
      .catch(() => undefined)
      .finally(() => settled(node));
  };

  const settled = (node: string): void => {
    const held = waiting.get(node);
    if (held !== undefined) {
      hooks.show(node, held);
    }
    run(node);
  };

  return (node: string, delta: DeviceSettings): void => {
    const queued = waiting.get(node);
    waiting.set(node, queued === undefined ? delta : mergeSettings(queued, delta));
    if (!inFlight.has(node)) {
      run(node);
    }
  };
}

/** Merges `delta` into the cached settings of the radio `node` runs, ahead of the server. */
function showSettings(queryClient: QueryClient, node: string, delta: DeviceSettings): void {
  const radio = cachedRadio(queryClient, node);
  if (radio === undefined) {
    return;
  }
  void queryClient.cancelQueries({ queryKey: STATE_KEY });
  queryClient.setQueryData<StateSnapshot>(STATE_KEY, (prev) =>
    prev === undefined
      ? prev
      : {
          ...prev,
          device_sets: prev.device_sets.map((d) =>
            d.id === radio.id ? { ...d, settings: mergeSettings(d.settings, delta) } : d,
          ),
        },
  );
}

export function refusedByRadio(error: unknown): error is Error {
  return error instanceof Error && (error as { code?: unknown }).code === "engine";
}

export function useDevicePatch(): {
  applyPatch: (node: string, delta: DeviceSettings) => void;
  cachedSettings: (node: string) => DeviceSettings | undefined;
} {
  const queryClient = useQueryClient();
  const patchMut = useMutation({
    mutationFn: (v: { node: string; settings: DeviceSettings }) =>
      patchNodeDevice(v.node, v.settings),
    meta: { errors: (error) => (refusedByRadio(error) ? "log" : "toast") },
  });

  const mutate = useRef(patchMut.mutateAsync);
  useLayoutEffect(() => {
    mutate.current = patchMut.mutateAsync;
  });
  const queue = useRef<((node: string, delta: DeviceSettings) => void) | null>(null);
  queue.current ??= createPatchQueue((node, settings) => mutate.current({ node, settings }), {
    show: (node, waiting) => showSettings(queryClient, node, waiting),
    drained: () => void queryClient.invalidateQueries({ queryKey: STATE_KEY }),
  });

  const applyPatch = (node: string, delta: DeviceSettings): void => {
    const current = cachedRadio(queryClient, node);
    if (current === undefined) {
      return;
    }
    const followed = followOffset(current.settings, delta);
    showSettings(queryClient, node, followed);
    queue.current?.(node, followed);
  };

  const cachedSettings = (node: string): DeviceSettings | undefined =>
    cachedRadio(queryClient, node)?.settings;

  return { applyPatch, cachedSettings };
}

import { deepEqual } from "./deepEqual";
import type { ChannelParams, ChannelSettings } from "./types";

export interface ChannelQueuePorts {
  read: (node: string) => ChannelSettings | undefined;
  show: (node: string, settings: ChannelSettings) => void;
  send: (node: string, settings: ChannelSettings, base: ChannelSettings) => Promise<unknown>;
  failed: (error: unknown) => void;
  drained: () => void;
}

interface Lane {
  base: ChannelSettings;
  desired: ChannelSettings;
}

/// One PATCH per channel in flight. Edits made meanwhile fold into `desired` and go out
/// next, against the settings the server last acknowledged, so the newest edit always wins.
/// A refused PATCH takes only its own change with it: later edits move onto the last base.
export function createChannelQueue(
  ports: ChannelQueuePorts,
): (node: string, edit: (current: ChannelSettings) => ChannelSettings) => void {
  const lanes = new Map<string, Lane>();

  const settle = (node: string, lane: Lane, sent: ChannelSettings, ok: boolean): void => {
    const edited = lane.desired !== sent;
    if (ok) {
      lane.base = sent;
    } else if (edited) {
      lane.desired = settingsOnto(lane.base, sent, lane.desired);
    }
    if (edited) {
      ports.show(node, lane.desired);
    }
    if (!edited || deepEqual(lane.desired, lane.base)) {
      lanes.delete(node);
      ports.drained();
      return;
    }
    pump(node, lane);
  };

  const pump = (node: string, lane: Lane): void => {
    const sent = lane.desired;
    ports.send(node, sent, lane.base).then(
      () => settle(node, lane, sent, true),
      (error: unknown) => {
        ports.failed(error);
        settle(node, lane, sent, false);
      },
    );
  };

  return (node, edit) => {
    const lane = lanes.get(node);
    const current = lane?.desired ?? ports.read(node);
    if (current === undefined) {
      return;
    }
    const next = edit(current);
    ports.show(node, next);
    if (lane !== undefined) {
      lane.desired = next;
      return;
    }
    const fresh: Lane = { base: current, desired: next };
    lanes.set(node, fresh);
    pump(node, fresh);
  };
}

type Fields = Readonly<Record<string, unknown>>;

function isFields(value: unknown): value is Fields {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function sameKeys(a: Fields, b: Fields): boolean {
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((key) => key in b);
}

function settingsOnto(
  base: ChannelSettings,
  refused: ChannelSettings,
  desired: ChannelSettings,
): ChannelSettings {
  const unchanged = <K extends keyof ChannelSettings>(key: K): ChannelSettings[K] =>
    deepEqual(refused[key], desired[key]) ? base[key] : desired[key];
  return {
    frequency_hz: unchanged("frequency_hz"),
    squelch: unchanged("squelch"),
    blanker: unchanged("blanker"),
    if_filter: unchanged("if_filter"),
    params: paramsOnto(base.params, refused.params, desired.params),
  };
}

function paramsOnto(
  base: ChannelParams,
  refused: ChannelParams,
  desired: ChannelParams,
): ChannelParams {
  if (deepEqual(refused, desired)) {
    return base;
  }
  if (base.type !== desired.type || refused.type !== desired.type) {
    return desired;
  }
  const settings = fieldsOnto(base.settings ?? {}, refused.settings ?? {}, desired.settings ?? {});
  return { ...desired, settings };
}

function fieldsOnto(base: Fields, refused: Fields, desired: Fields): Fields {
  const next: Record<string, unknown> = { ...base };
  for (const key of new Set([...Object.keys(refused), ...Object.keys(desired)])) {
    if (deepEqual(refused[key], desired[key])) {
      continue;
    }
    if (key in desired) {
      next[key] = valueOnto(base[key], refused[key], desired[key]);
    } else {
      delete next[key];
    }
  }
  return next;
}

/// Objects of another shape are other variants of one choice, which only fit whole.
function valueOnto(base: unknown, refused: unknown, desired: unknown): unknown {
  const nested =
    isFields(base) &&
    isFields(refused) &&
    isFields(desired) &&
    sameKeys(base, desired) &&
    sameKeys(refused, desired);
  return nested ? fieldsOnto(base, refused, desired) : desired;
}

import { useShallow } from "zustand/react/shallow";
import { defineLiveStore, type LiveState } from "./liveStore";
import type { ChannelLevel } from "./types";

export const FLUSH_MS = 100;

export const LEVEL_FLOOR_DB = -140;

export type SetLevels = Readonly<Record<number, ChannelLevel>>;

export type LanePeaks = Readonly<Record<number, number>>;

interface Levels {
  byDeviceSet: Readonly<Record<number, SetLevels>>;
  lanesByDeviceSet: Readonly<Record<number, LanePeaks>>;
}

export type LevelState = LiveState<Levels, { clear: (deviceSet: number) => void }>;

function without<T>(record: Readonly<Record<number, T>>, key: number): Readonly<Record<number, T>> {
  const { [key]: _dropped, ...rest } = record;
  return rest;
}

export const useLevelStore = defineLiveStore<Levels, { clear: (deviceSet: number) => void }>({
  name: "levels",
  lifetime: "connection",
  flushMs: FLUSH_MS,
  initial: () => ({ byDeviceSet: {}, lanesByDeviceSet: {} }),
  observe: (event, set) => {
    if (event.type !== "ChannelLevels") {
      return;
    }
    const byChannel: Record<number, ChannelLevel> = {};
    for (const level of event.data.levels) {
      byChannel[level.channel] = level;
    }
    const byLane: Record<number, number> = {};
    for (const lane of event.data.lanes ?? []) {
      byLane[lane.stream] = lane.peak_db;
    }
    const deviceSet = event.data.device_set;
    set((state) => ({
      byDeviceSet: { ...state.byDeviceSet, [deviceSet]: byChannel },
      lanesByDeviceSet: { ...state.lanesByDeviceSet, [deviceSet]: byLane },
    }));
  },
  actions: (set) => ({
    clear: (deviceSet) =>
      set((state) =>
        deviceSet in state.byDeviceSet || deviceSet in state.lanesByDeviceSet
          ? {
              byDeviceSet: without(state.byDeviceSet, deviceSet),
              lanesByDeviceSet: without(state.lanesByDeviceSet, deviceSet),
            }
          : {},
      ),
  }),
});

/** A channel on a running radio, as the level stream names it. */
export interface LevelSource {
  deviceSet: number;
  id: number;
}

export function levelOf(state: LevelState, source: LevelSource | null): ChannelLevel | undefined {
  return source === null ? undefined : state.byDeviceSet[source.deviceSet]?.[source.id];
}

export function useChannelLevel(source: LevelSource | null): ChannelLevel | undefined {
  return useLevelStore((state) => levelOf(state, source));
}

/** The tuning offset the channel heard, in whole hertz, so a face redraws only when it moves. */
export function useChannelShiftHz(source: LevelSource | null): number {
  return useLevelStore((state) => Math.round(levelOf(state, source)?.shift_hz ?? 0));
}

export function useChannelOpen(source: LevelSource | null): boolean {
  return useLevelStore((state) => audioPassing(levelOf(state, source)));
}

export function levelUnit(db: number, floorDb = -90): number {
  if (!Number.isFinite(db) || db <= floorDb) {
    return 0;
  }
  return Math.min(1, (db - floorDb) / -floorDb);
}

export function gateDb(
  level: ChannelLevel | undefined,
  settingDb: number | null | undefined,
): number | null {
  return level?.squelch_db ?? settingDb ?? null;
}

/** How far off its tuning each channel hears, in whole hertz, for those that hear off it. */
export type ChannelShifts = Readonly<Record<number, number>>;

const NO_SHIFTS: ChannelShifts = {};

export function shiftsOf(levels: SetLevels | undefined): ChannelShifts {
  let shifts: Record<number, number> | null = null;
  for (const level of Object.values(levels ?? {})) {
    const shiftHz = Math.round(level.shift_hz ?? 0);
    if (shiftHz !== 0) {
      shifts ??= {};
      shifts[level.channel] = shiftHz;
    }
  }
  return shifts ?? NO_SHIFTS;
}

/** The shifts on one radio, so a plot redraws only when a channel moves and not at every level. */
export function useChannelShifts(deviceSet: number | null): ChannelShifts {
  return useLevelStore(
    useShallow((state) =>
      deviceSet === null ? NO_SHIFTS : shiftsOf(state.byDeviceSet[deviceSet]),
    ),
  );
}

export function formatLevel(db: number | undefined): string {
  if (db === undefined || !Number.isFinite(db) || db <= LEVEL_FLOOR_DB) {
    return "-";
  }
  return `${db.toFixed(1)} dB`;
}

export function audioPassing(level: ChannelLevel | undefined): boolean {
  return level?.open === true;
}

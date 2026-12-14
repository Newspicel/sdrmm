import { feedsOf, resolvedNode } from "../../lib/resolved";
import type { DeviceSet, PatternView, ResolvedPatch, TransmitArrayStatus } from "../../lib/types";

export const CALIBRATE_TITLE =
  "Sends a tone from each antenna in turn and measures it on the probe lane";

/** The transmitter that sends through this array, whichever radio carries it. */
function carrierOf(sets: readonly Pick<DeviceSet, "transmit">[], node: string) {
  for (const set of sets) {
    if (set.transmit?.array != null && set.transmit.array.node === node) {
      return set.transmit;
    }
  }
  return null;
}

export function transmitArrayStatusOf(
  sets: readonly Pick<DeviceSet, "transmit">[],
  node: string,
): TransmitArrayStatus | null {
  return carrierOf(sets, node)?.array ?? null;
}

/** The frequency the array's transmitter sends on. */
export function arrayFrequencyOf(
  sets: readonly Pick<DeviceSet, "transmit">[],
  node: string,
): number | null {
  return carrierOf(sets, node)?.frequency_hz ?? null;
}

/** How many antennas the array's outputs drive. */
export function antennasOf(patch: ResolvedPatch | null, node: string): number {
  const ports = resolvedNode(patch, node)?.ports ?? [];
  return ports.filter((port) => port.direction === "out" && (port.reaches ?? []).length > 0).length;
}

export function probeWired(patch: ResolvedPatch | null, node: string): boolean {
  return feedsOf(patch, node, "probe").length > 0;
}

/** The beam to draw: the live one, or an idle one that keeps the face's shape. */
export function beamOf(
  status: TransmitArrayStatus | null,
  antennas: number,
  nulls: readonly number[],
): PatternView {
  return (
    status?.beam ?? {
      pattern: [],
      nulls_deg: [...nulls],
      weights: Array.from({ length: antennas }, () => ({
        amplitude_db: Number.NEGATIVE_INFINITY,
        phase_deg: 0,
      })),
    }
  );
}

/** Where the antenna chains come from: a calibration under way, a finished one, or the trim. */
export function calText(status: TransmitArrayStatus | null): string {
  if (status?.calibrating != null) {
    return `${status.calibrating.step}/${status.calibrating.steps}`;
  }
  return status?.calibrated === true ? "Measured" : "Trim";
}

export function canCalibrate(status: TransmitArrayStatus | null, probed: boolean): boolean {
  return status !== null && probed && status.calibrating == null;
}

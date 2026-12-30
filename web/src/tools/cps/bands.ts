import type { CodeplugChannel } from "../../lib/types";

const MHZ = 1_000_000;
const BREAK_HZ = 10 * MHZ;
const MAX_BANDS = 6;

/** A stretch of spectrum the channels use, in whole MHz. */
export interface Band {
  from: number;
  to: number;
}

function used(channel: CodeplugChannel): number[] {
  return channel.rx_only === true ? [channel.rx_hz] : [channel.rx_hz, channel.tx_hz];
}

function around(low: number, high: number): Band {
  const from = Math.floor(low / MHZ) * MHZ;
  return { from, to: Math.max(from + MHZ, Math.ceil(high / MHZ) * MHZ) };
}

/** The bands in use, broken at the widest empty stretches. */
export function usedBands(channels: readonly CodeplugChannel[]): Band[] {
  const hz = channels
    .flatMap(used)
    .filter((at) => at > 0)
    .toSorted((a, b) => a - b);
  const breaks = hz
    .map((at, index) => ({ index, empty: at - (hz[index - 1] ?? at) }))
    .filter(({ empty }) => empty > BREAK_HZ)
    .toSorted((a, b) => b.empty - a.empty)
    .slice(0, MAX_BANDS - 1)
    .map(({ index }) => index)
    .toSorted((a, b) => a - b);
  const starts = hz.length === 0 ? [] : [0, ...breaks];
  return starts.map((start, at) => {
    const end = starts[at + 1] ?? hz.length;
    return around(hz[start] ?? 0, hz[end - 1] ?? 0);
  });
}

export function holds(band: Band, hz: number): boolean {
  return hz >= band.from && hz <= band.to;
}

/** Where a frequency stands in its band, 0 to 1. */
export function placeIn(band: Band, hz: number): number {
  return (hz - band.from) / (band.to - band.from);
}

/** The channels on the receive frequency nearest to `hz`, none when it is over `reach` away. */
export function channelsNear(
  channels: readonly CodeplugChannel[],
  hz: number,
  reach: number,
): number[] {
  const nearest = channels.reduce<number | null>((best, { rx_hz }) => {
    const away = Math.abs(rx_hz - hz);
    return away <= reach && (best === null || away < Math.abs(best - hz)) ? rx_hz : best;
  }, null);
  return channels.flatMap(({ rx_hz }, index) => (rx_hz === nearest ? [index] : []));
}

/** The next of `near` after the picked one, so clicking on goes through channels that share a spot. */
export function nextOf(near: readonly number[], picked: number): number | undefined {
  return near[(near.indexOf(picked) + 1) % near.length];
}

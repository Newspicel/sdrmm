import { describe, expect, it } from "vitest";
import type { CodeplugChannel } from "../../lib/types";
import { channelsNear, nextOf, placeIn, usedBands } from "./bands";

const MHZ = 1_000_000;

const channel = (rx: number, tx = rx, rx_only = false): CodeplugChannel => ({
  name: String(rx),
  rx_hz: rx * MHZ,
  tx_hz: tx * MHZ,
  rx_only,
  mode: "fm",
});

const inMhz = (channels: CodeplugChannel[]) =>
  usedBands(channels).map(({ from, to }) => [from / MHZ, to / MHZ]);

describe("the bands a codeplug uses", () => {
  it("breaks at wide gaps and keeps a repeater's input with its output", () => {
    expect(inMhz([channel(145.6, 145), channel(438.2, 430.6), channel(446.1)])).toEqual([
      [145, 146],
      [430, 447],
    ]);
  });

  it("leaves out where a receive-only channel would send", () => {
    expect(inMhz([channel(118.5, 400, true)])).toEqual([[118, 119]]);
  });

  it("gives a channel on a whole MHz some width", () => {
    expect(inMhz([channel(145)])).toEqual([[145, 146]]);
  });

  it("has none without channels, and never more than six", () => {
    expect(inMhz([])).toEqual([]);
    expect(inMhz([50, 80, 120, 200, 300, 400, 450, 700].map((mhz) => channel(mhz)))).toHaveLength(
      6,
    );
  });

  it("places a frequency within its band", () => {
    expect(placeIn({ from: 430 * MHZ, to: 440 * MHZ }, 435 * MHZ)).toBe(0.5);
  });
});

describe("channels under the pointer", () => {
  const channels = [channel(145), channel(438), channel(438), channel(439)];

  it("finds all on the nearest frequency within reach", () => {
    expect(channelsNear(channels, 438.2 * MHZ, MHZ)).toEqual([1, 2]);
    expect(channelsNear(channels, 300 * MHZ, MHZ)).toEqual([]);
  });

  it("goes round the ones that share a frequency", () => {
    expect(nextOf([1, 2], 0)).toBe(1);
    expect(nextOf([1, 2], 1)).toBe(2);
    expect(nextOf([1, 2], 2)).toBe(1);
    expect(nextOf([], 2)).toBe(undefined);
  });
});

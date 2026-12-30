import { type PointerEvent, useState } from "react";
import { SURFACE } from "../../components/controls";
import type { CodeplugChannel } from "../../lib/types";
import { type Band, channelsNear, holds, nextOf, placeIn, usedBands } from "./bands";
import { channelKind, formatMhz } from "./cps";

const MHZ = 1_000_000;
const REACH_PX = 10;
const TICKS = 1000;
const NAMES_SHOWN = 4;
const LANES = ["fm", "dmr"] as const;

interface Near {
  band: number;
  channels: number[];
}

interface MapProps {
  channels: readonly CodeplugChannel[];
  /** The channels the list shows; the others stand back. */
  shown: readonly number[];
  picked: number;
  onPick: (index: number) => void;
}

/** Where the channels sit in the spectrum, one lane per mode. */
export function BandMap({ channels, shown, picked, onPick }: MapProps) {
  const [near, setNear] = useState<Near | null>(null);
  const bands = usedBands(channels);
  const lit = new Set(shown);
  const channel = channels[picked];
  return (
    <figure
      className="flex shrink-0 gap-3 border-b border-line bg-panel px-3 pt-1 pb-1.5"
      aria-label={`${channels.length} channels by frequency`}
    >
      <div className="flex w-7 shrink-0 flex-col pt-4 font-mono text-plot text-ink-faint">
        {LANES.map((lane) => (
          <span key={lane} className="flex h-4 items-center">
            {lane.toUpperCase()}
          </span>
        ))}
      </div>
      <div className="flex min-w-0 flex-1 gap-8">
        {bands.length === 0 && <EmptyBand />}
        {bands.map((band, at) => (
          <div
            key={band.from}
            className="relative min-w-16"
            style={{ flex: `${Math.sqrt((band.to - band.from) / MHZ)} 1 0` }}
          >
            <div
              className="cursor-pointer pt-4"
              onPointerMove={(event) =>
                setNear({
                  band: at,
                  channels: under(event, channels, band).filter((index) => lit.has(index)),
                })
              }
              onPointerLeave={() => setNear(null)}
              onPointerDown={(event) => {
                const next = nextOf(
                  under(event, channels, band).filter((index) => lit.has(index)),
                  picked,
                );
                if (next !== undefined) {
                  onPick(next);
                }
              }}
            >
              <Lanes band={band} channels={channels} lit={lit} />
              {channel !== undefined && <Picked band={band} channel={channel} />}
            </div>
            <Ends from={band.from / MHZ} to={band.to / MHZ} />
            {near?.band === at && <Hint band={band} channels={channels} near={near.channels} />}
          </div>
        ))}
      </div>
    </figure>
  );
}

function under(
  event: PointerEvent<HTMLDivElement>,
  channels: readonly CodeplugChannel[],
  band: Band,
): number[] {
  const box = event.currentTarget.getBoundingClientRect();
  if (box.width === 0) {
    return [];
  }
  const span = band.to - band.from;
  const hz = band.from + ((event.clientX - box.left) / box.width) * span;
  const near = channelsNear(channels, hz, (REACH_PX / box.width) * span);
  return near.some((index) => holds(band, channels[index]?.rx_hz ?? 0)) ? near : [];
}

function EmptyBand() {
  return (
    <div className="flex-1 pt-4">
      {LANES.map((lane) => (
        <div key={lane} className="h-4 border-b border-line" />
      ))}
      <div className="h-3.5" />
    </div>
  );
}

function ticks(
  channels: readonly CodeplugChannel[],
  band: Band,
  wanted: (channel: CodeplugChannel, index: number) => boolean,
): string {
  const at = channels.flatMap((channel, index) =>
    holds(band, channel.rx_hz) && wanted(channel, index)
      ? [Math.round(placeIn(band, channel.rx_hz) * TICKS)]
      : [],
  );
  return [...new Set(at)].map((x) => `M${x} 2V14`).join("");
}

function Lanes({
  band,
  channels,
  lit,
}: {
  band: Band;
  channels: readonly CodeplugChannel[];
  lit: ReadonlySet<number>;
}) {
  return LANES.map((lane) => (
    <svg
      key={lane}
      aria-hidden
      className="block h-4 w-full overflow-visible border-b border-line"
      viewBox={`0 0 ${TICKS} 16`}
      preserveAspectRatio="none"
      strokeWidth={2}
    >
      <path
        className="stroke-line-strong"
        vectorEffect="non-scaling-stroke"
        d={ticks(channels, band, (entry, index) => channelKind(entry) === lane && !lit.has(index))}
      />
      <path
        className="stroke-accent-dim"
        vectorEffect="non-scaling-stroke"
        d={ticks(channels, band, (entry, index) => channelKind(entry) === lane && lit.has(index))}
      />
    </svg>
  ));
}

const percent = (part: number) => `${part * 100}%`;

/** The picked channel, from where it listens to where it sends. */
function Picked({ band, channel }: { band: Band; channel: CodeplugChannel }) {
  const { rx_hz: rx, tx_hz: tx } = channel;
  const sends = channel.rx_only !== true && tx !== rx;
  const marks = [
    { label: "RX", hz: rx, below: sends && rx < tx },
    ...(sends ? [{ label: "TX", hz: tx, below: tx < rx }] : []),
  ].filter(({ hz }) => holds(band, hz));
  const [low, high] = [Math.min(rx, tx), Math.max(rx, tx)];
  return (
    <div aria-hidden className="pointer-events-none absolute inset-x-0 top-0 h-12">
      {sends && holds(band, low) && holds(band, high) && (
        <span
          className="absolute top-3.5 h-px bg-ink"
          style={{
            left: percent(placeIn(band, low)),
            right: percent(1 - placeIn(band, high)),
          }}
        />
      )}
      {marks.map(({ label, hz, below }) => (
        <span
          key={label}
          className="absolute top-0 bottom-0"
          style={{ left: percent(placeIn(band, hz)) }}
        >
          <span
            className={`absolute top-0 font-mono text-plot leading-none text-ink ${
              below ? "right-0 -mr-0.5" : "left-0 -ml-0.5"
            }`}
          >
            {label}
          </span>
          <span className="absolute top-3.5 bottom-0 -ml-px w-0.5 bg-ink" />
        </span>
      ))}
    </div>
  );
}

function Ends({ from, to }: { from: number; to: number }) {
  return (
    <div className="flex h-3.5 items-end justify-between font-mono text-plot leading-none text-ink-faint">
      <span>{from}</span>
      <span>{to} MHz</span>
    </div>
  );
}

function Hint({
  band,
  channels,
  near,
}: {
  band: Band;
  channels: readonly CodeplugChannel[];
  near: readonly number[];
}) {
  const names = near.flatMap((index) => channels[index]?.name ?? []);
  const hz = channels[near[0] ?? -1]?.rx_hz;
  if (hz === undefined) {
    return null;
  }
  const place = placeIn(band, hz);
  return (
    <div
      className={`${SURFACE} pointer-events-none absolute top-full z-20 flex w-max max-w-64 flex-col px-2 py-1 text-xs`}
      style={place > 0.5 ? { right: percent(1 - place) } : { left: percent(place) }}
    >
      <span className="font-mono text-ink">{formatMhz(hz)}</span>
      {names.slice(0, NAMES_SHOWN).map((name) => (
        <span key={name} className="truncate text-ink-dim">
          {name}
        </span>
      ))}
      {names.length > NAMES_SHOWN && (
        <span className="text-ink-faint">and {names.length - NAMES_SHOWN} more</span>
      )}
    </div>
  );
}

import { type KeyboardEvent, useEffect, useMemo, useRef, useState } from "react";
import { movesCanvas } from "../canvas/wheel";
import { Button, Input } from "./BaseControls";
import {
  type DialDigit,
  dialDigits,
  dialPlaces,
  digitDirection,
  parseFrequency,
  type Range,
  setDialDigit,
  stepDial,
} from "./dial";
import { Unit } from "./Unit";

export const DIAL_ID = "frequency-dial";

/// Scopes the dial to the node drawing it, so several faces can each carry one.
export function dialId(node: string, stream = 0): string {
  return stream === 0 ? `${DIAL_ID}:${node}` : `${DIAL_ID}:${node}:${stream}`;
}

const DIGIT_SIZE =
  "text-dial-sm @min-[17rem]:text-dial-md @min-[22rem]:text-dial-lg @min-[28rem]:text-dial-xl";

export function FrequencyDial({
  hz,
  range,
  onTune,
  disabled = false,
  wheelTunes = true,
  id = DIAL_ID,
}: {
  hz: number;
  range: Range;
  onTune: (hz: number) => void;
  disabled?: boolean;
  wheelTunes?: boolean;
  id?: string;
}) {
  const places = useMemo(() => dialPlaces(range.max), [range.max]);
  const digits = dialDigits(hz, places);
  const [active, setActive] = useState(() => places.indexOf(6));
  const [draft, setDraft] = useState<string | null>(null);
  const [entryHeight, setEntryHeight] = useState(0);
  const dialRef = useRef<HTMLDivElement>(null);
  const requested = useRef(hz);

  useEffect(() => {
    requested.current = hz;
  }, [hz]);

  const index = Math.min(active, places.length - 1);
  const place = places[index] ?? 6;

  useEffect(() => {
    const dial = dialRef.current;
    if (dial === null || draft !== null || disabled || !wheelTunes) {
      return;
    }
    const onWheel = (event: WheelEvent) => {
      const target = (event.target as HTMLElement).closest("[data-place]");
      const wheelPlace = Number(target?.getAttribute("data-place"));
      if (movesCanvas(event) || !Number.isFinite(wheelPlace)) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      setActive(places.indexOf(wheelPlace));
      const next = stepDial(requested.current, wheelPlace, event.deltaY < 0 ? 1 : -1, range);
      requested.current = next;
      onTune(next);
    };
    dial.addEventListener("wheel", onWheel, { passive: false });
    return () => dial.removeEventListener("wheel", onWheel);
  }, [places, range, onTune, draft, disabled, wheelTunes]);

  if (draft !== null) {
    return (
      <DirectEntry
        draft={draft}
        height={entryHeight}
        onDraft={setDraft}
        onCommit={(entered) => {
          setDraft(null);
          onTune(Math.min(range.max, Math.max(range.min, entered)));
        }}
      />
    );
  }

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>): void => {
    const key = event.key;
    if (key === "ArrowUp" || key === "ArrowDown") {
      event.preventDefault();
      onTune(stepDial(hz, place, key === "ArrowUp" ? 1 : -1, range));
    } else if (key === "PageUp" || key === "PageDown") {
      event.preventDefault();
      onTune(stepDial(hz, place + 1, key === "PageUp" ? 1 : -1, range));
    } else if (key === "ArrowLeft" || key === "ArrowRight") {
      event.preventDefault();
      const next = index + (key === "ArrowRight" ? 1 : -1);
      setActive(Math.min(places.length - 1, Math.max(0, next)));
    } else if (key === "Home" || key === "End") {
      event.preventDefault();
      setActive(key === "Home" ? 0 : places.length - 1);
    } else if (/^[0-9]$/.test(key)) {
      event.preventDefault();
      onTune(setDialDigit(hz, place, Number(key), range));
      setActive(Math.min(places.length - 1, index + 1));
    } else if (key === "Enter") {
      event.preventDefault();
      setEntryHeight(dialRef.current?.offsetHeight ?? 0);
      setDraft("");
    }
  };

  return (
    // biome-ignore lint/a11y/useSemanticElements: a spinbutton over ten place-value targets is
    // the roving-tabindex pattern; a native input cannot address one decade at a time.
    <div
      ref={dialRef}
      id={id}
      role="spinbutton"
      tabIndex={0}
      data-hotkeys="off"
      aria-label="Tuned frequency"
      aria-disabled={disabled || undefined}
      aria-valuenow={hz}
      aria-valuemin={range.min}
      aria-valuemax={range.max}
      aria-valuetext={`${(hz / 1e6).toFixed(6)} megahertz`}
      className="flex items-baseline rounded-control border border-line bg-well px-1.5 py-0.5 font-mono leading-none inset-shadow-well select-none text-shadow-glow text-shadow-vfo-glow"
      onKeyDown={disabled ? undefined : onKeyDown}
    >
      {digits.map((digit, i) => (
        <Digit
          key={digit.place}
          digit={digit}
          active={i === index}
          disabled={disabled}
          onSelect={() => setActive(i)}
          onStep={(direction) => onTune(stepDial(hz, digit.place, direction, range))}
        />
      ))}
      <Unit symbol="MHz" className="ml-2 self-baseline text-2xs tracking-wide text-ink-faint" />
    </div>
  );
}

function Digit({
  digit,
  active,
  disabled,
  onSelect,
  onStep,
}: {
  digit: DialDigit;
  active: boolean;
  disabled: boolean;
  onSelect: () => void;
  onStep: (direction: number) => void;
}) {
  const [armed, setArmed] = useState<number | null>(null);
  const separator = digit.place === 6 ? "." : digit.place === 3 ? " " : "";
  return (
    <>
      <Button
        type="button"
        tabIndex={-1}
        disabled={disabled}
        data-place={digit.place}
        aria-label={`${10 ** digit.place} hertz digit`}
        className={`relative min-h-7 overflow-hidden rounded-inset px-0.5 tabular-nums transition-colors duration-100 touch:min-h-10 ${DIGIT_SIZE} ${
          armed === null ? "" : armed > 0 ? "cursor-n-resize" : "cursor-s-resize"
        } ${
          armed !== null || active
            ? "text-accent"
            : digit.leading
              ? "text-ink-faint/60"
              : "text-vfo"
        } ${active ? "bg-accent/10 inset-shadow-rule-under inset-shadow-accent" : ""}`}
        onPointerDown={(event) => {
          const direction = digitDirection(event, event.currentTarget.getBoundingClientRect());
          if (direction === null) {
            return;
          }
          onSelect();
          onStep(direction);
        }}
        onPointerMove={(event) => {
          const half = halfAt(event.currentTarget, event.clientY);
          if (half !== armed) {
            setArmed(half);
          }
        }}
        onPointerLeave={() => setArmed(null)}
        onKeyDown={(event) => {
          if (event.key === "ArrowUp" || event.key === "ArrowDown") {
            event.stopPropagation();
            event.preventDefault();
            onStep(event.key === "ArrowUp" ? 1 : -1);
          }
        }}
      >
        {armed !== null && (
          <span
            aria-hidden
            className={`pointer-events-none absolute inset-x-0 h-1/2 bg-accent/15 ${
              armed > 0 ? "top-0" : "bottom-0"
            }`}
          />
        )}
        <span className="relative">{digit.digit}</span>
      </Button>
      {separator !== "" && (
        <span aria-hidden className={`text-vfo/60 ${DIGIT_SIZE}`}>
          {separator}
        </span>
      )}
    </>
  );
}

function halfAt(target: HTMLElement, clientY: number): number {
  const rect = target.getBoundingClientRect();
  return clientY < rect.top + rect.height / 2 ? 1 : -1;
}

export function DirectEntry({
  draft,
  height,
  onDraft,
  onCommit,
}: {
  draft: string;
  height: number;
  onDraft: (draft: string | null) => void;
  onCommit: (hz: number) => void;
}) {
  const parsed = parseFrequency(draft);
  const empty = draft.trim() === "";
  return (
    <Input
      autoFocus
      aria-label="Tune to frequency"
      placeholder="145.5 · 433800k · 2.4g"
      className={`h-9 w-[15ch] rounded-control border bg-well px-2 font-mono text-dial-sm leading-none tabular-nums text-ink placeholder:text-2xs placeholder:text-ink-faint @min-[22rem]:text-dial-md ${
        empty || parsed !== null ? "border-accent" : "border-danger"
      }`}
      style={height > 0 ? { height } : undefined}
      value={draft}
      onChange={(event) => onDraft(event.target.value)}
      onBlur={() => onDraft(null)}
      onKeyDown={(event) => {
        if (event.key === "Enter" && parsed !== null) {
          onCommit(parsed);
        } else if (event.key === "Escape") {
          onDraft(null);
        }
      }}
    />
  );
}

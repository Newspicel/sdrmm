import { kindEntry, kindHas } from "../../lib/eventKinds";
import { MAX_FILTER_IDS, MAX_FILTER_TEXT_LEN } from "../../lib/limits";
import type {
  Capability,
  EventFilterNode,
  EventKindEntry,
  Feed,
  FilterMode,
} from "../../lib/types";

export type TriState = "any" | "yes" | "no";

export function parseIds(text: string): number[] {
  const seen = new Set<number>();
  for (const token of text.split(/[\s,]+/)) {
    if (token === "") {
      continue;
    }
    const value = Number(token);
    if (!Number.isInteger(value) || value < 0) {
      continue;
    }
    seen.add(value);
  }
  return [...seen].slice(0, MAX_FILTER_IDS);
}

export function formatIds(ids: readonly number[] | undefined): string {
  return (ids ?? []).join(", ");
}

export function textLength(text: string): number {
  return Array.from(text).length;
}

export function parseWords(text: string): string[] {
  const seen = new Set<string>();
  for (const token of text.split(/[\s,]+/)) {
    const word = token.trim();
    if (word !== "" && textLength(word) <= MAX_FILTER_TEXT_LEN) {
      seen.add(word);
    }
  }
  return [...seen].slice(0, MAX_FILTER_IDS);
}

export function formatWords(words: readonly string[] | undefined): string {
  return (words ?? []).join(", ");
}

function everyKindHas(
  kinds: readonly string[],
  cap: Capability,
  entries: readonly EventKindEntry[],
): boolean {
  return kinds.length > 0 && kinds.every((kind) => kindHas(kind, cap, entries));
}

export function stationLabel(kinds: readonly string[], entries: readonly EventKindEntry[]): string {
  if (everyKindHas(kinds, "voice", entries)) {
    return "Radios seen";
  }
  const nouns = new Set(kinds.map((kind) => kindEntry(kind, entries)?.noun));
  const [noun] = nouns;
  if (everyKindHas(kinds, "station", entries) && nouns.size === 1 && noun !== undefined) {
    return noun;
  }
  return "Stations";
}

export function toTriState(value: boolean | null | undefined): TriState {
  if (value == null) {
    return "any";
  }
  return value ? "yes" : "no";
}

export function fromTriState(state: TriState): boolean | undefined {
  if (state === "any") {
    return undefined;
  }
  return state === "yes";
}

export function offeredBy(feeds: readonly Feed[]): string[] {
  const kinds = new Set<string>();
  for (const feed of feeds) {
    if (feed.payload.type === "events") {
      for (const kind of feed.payload.kinds) kinds.add(kind);
    }
  }
  return [...kinds].toSorted();
}

/** The kinds given a chip: each offered one, and each held one so a stale kind can be cleared. */
export function kindChoices(offered: readonly string[], held: readonly string[]): string[] {
  const kinds = [...new Set([...offered, ...held])].toSorted();
  return kinds.length > 1 || held.length > 0 ? kinds : [];
}

export const FILTER_MODES: readonly { value: FilterMode; label: string; title: string }[] = [
  { value: "keep", label: "Keep", title: "Only events matching every rule pass" },
  { value: "drop", label: "Drop", title: "Events matching every rule are removed" },
];

export function filterMode(filter: EventFilterNode): FilterMode {
  return filter.mode ?? "keep";
}

export function filterModeLabel(filter: EventFilterNode): string {
  const mode = filterMode(filter);
  return FILTER_MODES.find((option) => option.value === mode)?.label ?? mode;
}

/** How many rules narrow the filter: each set predicate counts once. */
export function ruleCount(filter: EventFilterNode): number {
  const set = [
    (filter.stations ?? []).length > 0,
    (filter.contains ?? "") !== "",
    filter.has_position != null,
    filter.has_text != null,
    (filter.talkgroups ?? []).length > 0,
    (filter.radios ?? []).length > 0,
    filter.encrypted != null,
    filter.emergency != null,
    (filter.min_duration_ms ?? 0) > 0,
    (filter.min_voice_ms ?? 0) > 0,
  ];
  return set.filter(Boolean).length;
}

export type PredicateKey =
  | "stations"
  | "contains"
  | "has_position"
  | "has_text"
  | "talkgroups"
  | "radios"
  | "encrypted"
  | "emergency"
  | "min_duration_ms"
  | "min_voice_ms";

export function predicatesFor(
  kinds: readonly string[],
  entries: readonly EventKindEntry[],
): PredicateKey[] {
  const touches = (cap: Capability) =>
    kinds.length === 0 || kinds.some((kind) => kindHas(kind, cap, entries));
  const shown: PredicateKey[] = ["stations", "contains"];
  if (touches("geo")) {
    shown.push("has_position");
  }
  if (touches("text")) {
    shown.push("has_text");
  }
  if (touches("voice")) {
    shown.push("talkgroups", "radios", "encrypted", "emergency");
  }
  if (touches("duration")) {
    shown.push("min_duration_ms");
  }
  if (touches("clip")) {
    shown.push("min_voice_ms");
  }
  return shown;
}

export interface PredicateSection {
  key: string;
  title: string;
  applies: string[];
  predicates: PredicateKey[];
}

export function sectionsFor(
  kinds: readonly string[],
  entries: readonly EventKindEntry[],
): PredicateSection[] {
  const shown = predicatesFor(kinds, entries);
  const pick = (keys: PredicateKey[]) => keys.filter((key) => shown.includes(key));
  const scope = (cap: Capability) => kinds.filter((kind) => kindHas(kind, cap, entries)).toSorted();
  const sections: PredicateSection[] = [];
  const any = pick(["stations", "contains"]);
  if (any.length > 0) {
    sections.push({
      key: "any",
      title: "Any event",
      applies: [...kinds].toSorted(),
      predicates: any,
    });
  }
  const position = pick(["has_position"]);
  if (position.length > 0) {
    sections.push({
      key: "position",
      title: "Position",
      applies: scope("geo"),
      predicates: position,
    });
  }
  const message = pick(["has_text"]);
  if (message.length > 0) {
    sections.push({
      key: "message",
      title: "Message",
      applies: scope("text"),
      predicates: message,
    });
  }
  const voice = pick([
    "talkgroups",
    "radios",
    "encrypted",
    "emergency",
    "min_duration_ms",
    "min_voice_ms",
  ]);
  if (voice.length > 0) {
    sections.push({
      key: "voice",
      title: "Voice",
      applies: scope("voice"),
      predicates: voice,
    });
  }
  return sections;
}

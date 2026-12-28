import { describe, expect, it } from "vitest";
import { MAX_FILTER_IDS, MAX_FILTER_KINDS, MAX_FILTER_TEXT_LEN } from "../../lib/limits";
import type { EventKind, Feed } from "../../lib/types";
import { CATALOG } from "../../test/catalog";
import { PROBE_CATALOG } from "../../test/kinds";
import {
  formatIds,
  fromTriState,
  kindChoices,
  offeredBy,
  parseIds,
  parseWords,
  predicatesFor,
  ruleCount,
  sectionsFor,
  stationLabel,
  textLength,
  toTriState,
} from "./eventFilter";

const KINDS = PROBE_CATALOG.event_kinds;

describe("parseIds", () => {
  it("takes commas, spaces and newlines alike", () => {
    expect(parseIds("505, 9\n77  1")).toEqual([505, 9, 77, 1]);
  });

  it("drops anything that is not a whole non-negative id", () => {
    expect(parseIds("505, abc, -3, 1.5, , 9")).toEqual([505, 9]);
  });

  it("keeps each id once", () => {
    expect(parseIds("505 505 505")).toEqual([505]);
  });

  it("stops at the limit the server enforces", () => {
    const many = Array.from({ length: MAX_FILTER_IDS + 50 }, (_, i) => i).join(",");
    expect(parseIds(many)).toHaveLength(MAX_FILTER_IDS);
  });

  it("round-trips through the text field", () => {
    expect(parseIds(formatIds([505, 9]))).toEqual([505, 9]);
  });
});

describe("tri-state flags", () => {
  it("maps an unset flag to any and back", () => {
    expect(toTriState(null)).toBe("any");
    expect(toTriState(undefined)).toBe("any");
    expect(fromTriState("any")).toBeUndefined();
  });

  it("maps both settled states", () => {
    expect(toTriState(true)).toBe("yes");
    expect(toTriState(false)).toBe("no");
    expect(fromTriState("yes")).toBe(true);
    expect(fromTriState("no")).toBe(false);
  });
});

function feed(source: string, kinds: EventKind[]): Feed {
  return { source, port: "events", payload: { type: "events", kinds } };
}

describe("offeredBy", () => {
  it("offers what the server says each wire carries, each kind once", () => {
    expect(offeredBy([feed("sat", ["satellite"]), feed("radio", ["dv", "call"])])).toEqual([
      "call",
      "dv",
      "satellite",
    ]);
    expect(offeredBy([feed("air", ["probe_plane"]), feed("air2", ["probe_plane"])])).toEqual([
      "probe_plane",
    ]);
  });

  it("offers nothing when nothing is wired", () => {
    expect(offeredBy([])).toEqual([]);
  });
});

describe("kindChoices", () => {
  it("keeps a held kind no wire offers, so it can be cleared", () => {
    expect(kindChoices(["call"], ["satellite"])).toEqual(["call", "satellite"]);
    expect(kindChoices([], ["satellite"])).toEqual(["satellite"]);
  });

  it("offers no choice for a single kind nobody picked", () => {
    expect(kindChoices(["call"], [])).toEqual([]);
    expect(kindChoices(["call", "dv"], [])).toEqual(["call", "dv"]);
  });
});

describe("predicatesFor", () => {
  it("offers an aircraft wire no talkgroups", () => {
    const shown = predicatesFor(["probe_plane"], KINDS);
    expect(shown).toEqual(["stations", "contains", "has_position"]);
    expect(shown).not.toContain("talkgroups");
    expect(shown).not.toContain("encrypted");
  });

  it("offers a pager wire neither talkgroups nor position", () => {
    expect(predicatesFor(["probe_pager"], KINDS)).toEqual(["stations", "contains"]);
  });

  it("offers a call wire the voice predicates and a duration", () => {
    expect(predicatesFor(["call"], KINDS)).toEqual([
      "stations",
      "contains",
      "talkgroups",
      "radios",
      "encrypted",
      "emergency",
      "min_duration_ms",
      "min_voice_ms",
    ]);
  });

  it("offers a raw voice wire no duration, since a frame has none", () => {
    expect(predicatesFor(["dv"], KINDS)).not.toContain("min_duration_ms");
    expect(predicatesFor(["dv"], KINDS)).toContain("talkgroups");
  });

  it("offers the union across a mixed wire", () => {
    const shown = predicatesFor(["probe_plane", "call"], KINDS);
    expect(shown).toContain("has_position");
    expect(shown).toContain("talkgroups");
  });
});

describe("stationLabel", () => {
  it("names what the wire actually carries", () => {
    expect(stationLabel(["probe_plane"], KINDS)).toBe("Aircraft");
    expect(stationLabel(["probe_ship"], KINDS)).toBe("Vessels");
    expect(stationLabel(["call", "dv"], KINDS)).toBe("Radios seen");
    expect(stationLabel(["probe_plane", "probe_pager"], KINDS)).toBe("Stations");
    expect(stationLabel(["probe_link", "probe_plane"], KINDS)).toBe("Aircraft");
    expect(stationLabel(["probe_text"], KINDS)).toBe("Stations");
    expect(stationLabel([], KINDS)).toBe("Stations");
  });
});

describe("parseWords", () => {
  it("splits on commas and spaces and keeps each once", () => {
    expect(parseWords("BAW890, RYR9AB  BAW890")).toEqual(["BAW890", "RYR9AB"]);
  });

  it("drops empties", () => {
    expect(parseWords(" , ,  ")).toEqual([]);
  });
});

const titles = (kinds: string[]) => sectionsFor(kinds, KINDS).map((s) => s.title);

describe("sectionsFor", () => {
  it("gives an aircraft wire only the sections that apply", () => {
    expect(titles(["probe_plane"])).toEqual(["Any event", "Position"]);
  });

  it("gives a pager wire one section", () => {
    expect(titles(["probe_pager"])).toEqual(["Any event"]);
    expect(sectionsFor(["probe_pager"], KINDS)[0]?.predicates).toEqual(["stations", "contains"]);
  });

  it("gives a call wire the voice section", () => {
    expect(titles(["call"])).toEqual(["Any event", "Voice"]);
    expect(sectionsFor(["call"], KINDS).at(-1)?.predicates).toEqual([
      "talkgroups",
      "radios",
      "encrypted",
      "emergency",
      "min_duration_ms",
      "min_voice_ms",
    ]);
  });

  it("narrows when a kind is picked out of a mixed wire", () => {
    expect(titles(["probe_plane", "call"])).toEqual(["Any event", "Position", "Voice"]);
    expect(titles(["probe_plane"])).toEqual(["Any event", "Position"]);
    expect(titles(["call"])).toEqual(["Any event", "Voice"]);
  });

  it("names the kinds each section judges, and nothing more", () => {
    const mixed = sectionsFor(["probe_plane", "call"], KINDS);
    expect(mixed.map((s) => [s.title, s.applies])).toEqual([
      ["Any event", ["call", "probe_plane"]],
      ["Position", ["probe_plane"]],
      ["Voice", ["call"]],
    ]);
  });
});

describe("filter words", () => {
  it("are measured in the characters wire counts, not utf-16 units", () => {
    const wide = "\u8def".repeat(MAX_FILTER_TEXT_LEN);
    expect(textLength(wide)).toBe(MAX_FILTER_TEXT_LEN);
    expect(parseWords(wide)).toEqual([wide]);
    const pairs = "\u{1f680}".repeat(MAX_FILTER_TEXT_LEN);
    expect(pairs.length).toBe(MAX_FILTER_TEXT_LEN * 2);
    expect(parseWords(pairs)).toEqual([pairs]);
    expect(parseWords("\u8def".repeat(MAX_FILTER_TEXT_LEN + 1))).toEqual([]);
  });
});

describe("the kind cap", () => {
  it("leaves room for every kind the catalog offers", () => {
    expect(CATALOG.event_kinds.length).toBeLessThanOrEqual(MAX_FILTER_KINDS);
  });
});

describe("ruleCount", () => {
  it("counts each set rule once and ignores the mode", () => {
    expect(ruleCount({})).toBe(0);
    expect(ruleCount({ mode: "drop", min_duration_ms: 0, stations: [] })).toBe(0);
    expect(ruleCount({ contains: "x", encrypted: false, talkgroups: [1] })).toBe(3);
    expect(ruleCount({ min_voice_ms: 300 })).toBe(1);
  });
});

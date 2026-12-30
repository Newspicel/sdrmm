import { describe, expect, it } from "vitest";
import type { Codeplug } from "../../lib/types";
import {
  contactInUse,
  keyInUse,
  parseHz,
  parseKey,
  parseShift,
  parseTone,
  parseWhole,
  withChannel,
  withContact,
  withKey,
} from "./edit";

const CODEPLUG: Codeplug = {
  version: 1,
  channels: [
    { name: "Team", rx_hz: 1, tx_hz: 1, mode: "dmr", color_code: 5, contact: "TG 1", key: "Team" },
    { name: "PMR 1", rx_hz: 2, tx_hz: 2, mode: "fm" },
  ],
  contacts: [
    { name: "TG 1", number: 1 },
    { name: "TG 2", number: 2 },
    { name: "TG 3", number: 3 },
  ],
  group_lists: [{ name: "All", contacts: ["TG 2"] }],
  keys: [
    { name: "Team", kind: "arc4", id: 1, key: "0102030405" },
    { name: "Spare", kind: "arc4", id: 2, key: "0102030406" },
  ],
};

describe("codeplug fields", () => {
  it("reads a signed shift, and nothing as none", () => {
    expect(parseShift("-7,6")).toBe(-7_600_000);
    expect(parseShift("+0.6")).toBe(600_000);
    expect(parseShift("")).toBe(0);
    expect(parseShift("up")).toBe(null);
  });

  it("reads MHz with a point or a comma and refuses the rest", () => {
    expect(parseHz("446.00625")).toBe(446_006_250);
    expect(parseHz("446,00625")).toBe(446_006_250);
    expect(parseHz("")).toBe(null);
    expect(parseHz("0")).toBe(null);
    expect(parseHz("abc")).toBe(null);
  });

  it("reads whole numbers inside their range only", () => {
    expect(parseWhole(" 15 ", 0, 15)).toBe(15);
    expect(parseWhole("16", 0, 15)).toBe(null);
    expect(parseWhole("1.5", 0, 15)).toBe(null);
    expect(parseWhole("", 0, 15)).toBe(null);
  });

  it("reads a tone as CTCSS or DCS", () => {
    expect(parseTone("88,5")).toEqual({ kind: "ctcss", decihertz: 885 });
    expect(parseTone("d023i")).toEqual({ kind: "dcs", code: 23, inverted: true });
    expect(parseTone("D754")).toEqual({ kind: "dcs", code: 754, inverted: false });
    expect(parseTone("")).toBe(null);
    expect(parseTone("D089")).toBe(undefined);
    expect(parseTone("12")).toBe(undefined);
  });

  it("takes a key only at the length its kind needs", () => {
    expect(parseKey("01 02 03 04 ab", "arc4")).toBe("01020304AB");
    expect(parseKey("0102030405", "aes128")).toBe(null);
    expect(parseKey("01020304zz", "arc4")).toBe(null);
  });
});

describe("codeplug edits", () => {
  it("changes one entry and leaves the others and the original alone", () => {
    const next = withChannel(CODEPLUG, 0, { color_code: 7 });
    expect(next.channels?.[0]).toMatchObject({ name: "Team", color_code: 7, contact: "TG 1" });
    expect(next.channels?.[1]).toBe(CODEPLUG.channels?.[1]);
    expect(CODEPLUG.channels?.[0]).toMatchObject({ color_code: 5 });
    expect(withContact(CODEPLUG, 1, { number: 9 }).contacts?.map((c) => c.number)).toEqual([
      1, 9, 3,
    ]);
    expect(withKey(CODEPLUG, 1, { id: 9 }).keys?.map((key) => key.id)).toEqual([1, 9]);
  });

  it("drops what only the old mode has", () => {
    const [channel] = withChannel(CODEPLUG, 0, { mode: "fm" }).channels ?? [];
    expect(channel).toMatchObject({ name: "Team", mode: "fm" });
    expect(channel).not.toHaveProperty("color_code");
  });

  it("knows what a channel or list still needs", () => {
    expect(keyInUse(CODEPLUG, "Team")).toBe(true);
    expect(keyInUse(CODEPLUG, "Spare")).toBe(false);
    expect(contactInUse(CODEPLUG, "TG 1")).toBe(true);
    expect(contactInUse(CODEPLUG, "TG 2")).toBe(true);
    expect(contactInUse(CODEPLUG, "TG 3")).toBe(false);
  });
});

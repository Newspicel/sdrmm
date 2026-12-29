import { describe, expect, it } from "vitest";
import { copiedChannel, entryNames, inMode, removed, renamed } from "./entries";
import { CODEPLUG, MODEL } from "./settings.fixture";

const MODELS = [MODEL];

describe("renaming an entry", () => {
  it("takes along everything that names a channel", () => {
    const next = renamed(CODEPLUG, MODELS, "channels", 0, " Ops ");
    expect(entryNames(next ?? CODEPLUG, "channels")).toEqual(["Ops", "PMR"]);
    expect(next?.zones?.[0]?.channels_a).toEqual(["Ops", "PMR"]);
    expect(next?.zones?.[0]?.current_a).toBe("Ops");
    expect(next?.scan_lists?.[0]).toMatchObject({
      channels: ["PMR", "Ops"],
      primary: { target: "channel", name: "Ops" },
    });
    const settings = next?.radio_settings?.["radio"];
    expect(settings?.channels).toEqual({ Ops: { scan: 1, place: ["Lake"] } });
    expect(settings?.tables?.["places"]?.[0]).toEqual({ name: "Hill", channel: "Ops" });
    expect(next?.radio_settings?.["other"]).toEqual({ values: { key_1: 1 } });
  });

  it("takes along what names the other entries", () => {
    const contact = renamed(CODEPLUG, MODELS, "contacts", 0, "TG 9");
    expect(contact?.channels?.[0]).toMatchObject({ contact: "TG 9" });
    expect(contact?.group_lists?.[0]?.contacts).toEqual(["TG 9"]);
    expect(contact?.radio_settings?.["radio"]?.contacts).toEqual({ "TG 9": { city: "Wien" } });
    const id = renamed(CODEPLUG, MODELS, "radio_ids", 0, "You");
    expect(id?.channels?.[0]).toMatchObject({ radio_id: "You" });
    expect(id?.settings?.default_radio_id).toBe("You");
    const zone = renamed(CODEPLUG, MODELS, "zones", 0, "Base");
    expect(zone?.radio_settings?.["radio"]?.values?.["home"]).toBe("Base");
    const scan = renamed(CODEPLUG, MODELS, "scan_lists", 0, "Some");
    expect(scan?.channels?.[1]?.scan_list).toBe("Some");
  });

  it("refuses an empty or taken name", () => {
    expect(renamed(CODEPLUG, MODELS, "channels", 0, " ")).toBe(null);
    expect(renamed(CODEPLUG, MODELS, "channels", 0, "PMR")).toBe(null);
  });
});

describe("removing an entry", () => {
  it("leaves nothing that names it", () => {
    const next = removed(CODEPLUG, MODELS, "channels", 0);
    expect(entryNames(next, "channels")).toEqual(["PMR"]);
    expect(next.zones?.[0]?.channels_a).toEqual(["PMR"]);
    expect(next.zones?.[0]?.current_a).toBe(null);
    expect(next.scan_lists?.[0]).toMatchObject({ channels: ["PMR"], primary: null });
    const settings = next.radio_settings?.["radio"];
    expect(settings?.channels).toEqual({});
    expect(settings?.tables?.["places"]?.[0]).toEqual({ name: "Hill" });
    const contact = removed(CODEPLUG, MODELS, "contacts", 0);
    expect(contact.radio_settings?.["radio"]?.contacts).toEqual({});
    const zone = removed(CODEPLUG, MODELS, "zones", 0);
    expect(zone.radio_settings?.["radio"]?.values?.["home"]).toBe(0);
  });
});

describe("channels", () => {
  it("copies one with what a radio adds to it", () => {
    const next = copiedChannel(CODEPLUG, 0, "Team 2");
    expect(entryNames(next, "channels")).toEqual(["Team", "Team 2", "PMR"]);
    expect(next.radio_settings?.["radio"]?.channels).toEqual({
      Team: { scan: 1, place: ["Lake"] },
      "Team 2": { scan: 1, place: ["Lake"] },
    });
    expect(entryNames(copiedChannel({ version: 1 }, 0, "One"), "channels")).toEqual(["One"]);
  });

  it("changes mode without the fields of the old one", () => {
    const team = CODEPLUG.channels?.[0];
    if (team === undefined) {
      throw new Error("the fixture has channels");
    }
    const fm = inMode(team, "fm");
    expect(fm).toMatchObject({ name: "Team", mode: "fm", bandwidth: "narrow" });
    expect(fm).not.toHaveProperty("contact");
  });
});

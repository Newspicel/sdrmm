import { describe, expect, it } from "vitest";
import type { RadioSettingField, RadioSettings, RadioSettingTable } from "../../lib/types";
import {
  fieldText,
  findFields,
  freeName,
  newRow,
  parseSetting,
  sectionIsHeld,
  settingModels,
  valueText,
  withCell,
  withoutRow,
  withoutSection,
  withValue,
} from "./settings";
import { CODEPLUG, MODEL } from "./settings.fixture";

const SCHEMA = MODEL.settings;
const { sections } = SCHEMA;
const SETTINGS = CODEPLUG.radio_settings?.["radio"] as RadioSettings;

function field(id: string): RadioSettingField {
  const found = sections.flatMap((section) => section.fields).find((entry) => entry.id === id);
  if (found === undefined) {
    throw new Error(`no field ${id}`);
  }
  return found;
}

function table(id: string): RadioSettingTable {
  const found = sections.flatMap((section) => section.tables).find((entry) => entry.id === id);
  if (found === undefined) {
    throw new Error(`no table ${id}`);
  }
  return found;
}

describe("setting values", () => {
  it("reads what was typed and refuses what the radio cannot hold", () => {
    expect(parseSetting(field("delay"), "1.5")).toBe(15);
    expect(parseSetting(field("delay"), "1,5")).toBe(15);
    expect(parseSetting(field("delay"), "1.2")).toBe(null);
    expect(parseSetting(field("delay"), "3")).toBe(null);
    expect(parseSetting(field("beacon"), "144.8")).toBe(144_800_000);
    expect(parseSetting(field("beacon"), "0")).toBe(0);
    expect(parseSetting(field("beacon"), "x")).toBe(null);
    expect(parseSetting(field("code"), "0312")).toBe("0312");
    expect(parseSetting(field("code"), "")).toBe("");
    expect(parseSetting(field("code"), "9")).toBe(null);
    expect(parseSetting(field("code"), "01230")).toBe(null);
  });

  it("shows a value as it is typed and as it reads", () => {
    expect(fieldText(field("delay"), 15)).toBe("1.5");
    expect(valueText(field("delay"), 15)).toBe("1.5 s");
    expect(valueText(field("key_1"), 7)).toBe("Monitor");
    expect(valueText(field("home"), "Home")).toBe("Home");
    expect(valueText(field("home"), 0)).toBe("None");
    expect(valueText(field("home"), undefined)).toBe("–");
  });

  it("takes a value out to leave it to the radio", () => {
    expect(withValue({ a: 1, b: 2 }, "a", undefined)).toEqual({ b: 2 });
    expect(withValue(undefined, "a", 1)).toEqual({ a: 1 });
  });
});

describe("setting tables", () => {
  it("lets other tables follow a row that is renamed or removed", () => {
    const renamed = withCell(SETTINGS, SCHEMA, "places", 0, "name", "Peak");
    expect(renamed?.tables?.["tours"]).toEqual([{ name: "Day", stops: ["Peak", "Lake"] }]);
    const gone = withoutRow(SETTINGS, SCHEMA, "places", 0);
    expect(gone.tables?.["tours"]).toEqual([{ name: "Day", stops: ["Lake"] }]);
    expect(gone.tables?.["places"]).toEqual([{ name: "Lake", channel: "PMR" }]);
  });

  it("lets settings and channels follow a row they name", () => {
    const renamed = withCell(SETTINGS, SCHEMA, "places", 1, "name", "Pond");
    expect(renamed?.values?.["start"]).toEqual(["Pond"]);
    expect(renamed?.channels?.["Team"]).toEqual({ scan: 1, place: ["Pond"] });
    const gone = withoutRow(SETTINGS, SCHEMA, "places", 1);
    expect(gone.values?.["start"]).toEqual([]);
    expect(gone.channels?.["Team"]).toEqual({ scan: 1, place: [] });
  });

  it("refuses two rows of one name where another table names them", () => {
    expect(withCell(SETTINGS, SCHEMA, "places", 0, "name", "Lake")).toBe(null);
    expect(withCell(SETTINGS, SCHEMA, "tours", 0, "name", "Lake")).not.toBe(null);
  });

  it("starts a row with a name of its own", () => {
    expect(newRow(table("places"), [{ name: "New" }])).toEqual({ name: "New 2" });
    expect(newRow(table("tours"), [])).toEqual({ name: "New", stops: [] });
    expect(freeName("Channel", ["Channe"], 6)).toBe("Chan 2");
  });
});

describe("setting sections", () => {
  it("leaves a whole section to the radio", () => {
    const [keys, sound] = sections;
    if (keys === undefined || sound === undefined) {
      throw new Error("the fixture has two sections");
    }
    expect(sectionIsHeld(SETTINGS, sound)).toBe(true);
    const left = withoutSection(SETTINGS, sound);
    expect(sectionIsHeld(left, sound)).toBe(false);
    expect(left.values).toEqual(SETTINGS.values);
    expect(left.channels).toEqual(SETTINGS.channels);
  });

  it("finds a setting by its name, help or section", () => {
    const ids = (text: string) => findFields(sections, text).map((entry) => entry.field.id);
    expect(ids("sound del")).toEqual(["delay"]);
    expect(ids("sends")).toEqual(["delay"]);
    expect(ids("buttons")).toEqual(["key_1", "home", "start"]);
  });

  it("offers the codeplug's own radio first and leaves out those without settings", () => {
    const other = { ...MODEL, id: "other" };
    const bare = { ...MODEL, id: "bare", settings: { sections: [], channel: [] } };
    const ids = (own: string | null) =>
      settingModels([bare, MODEL, other], { version: 1 }, own).map((model) => model.id);
    expect(ids("other")).toEqual(["other", "radio"]);
    expect(ids(null)).toEqual(["radio", "other"]);
  });
});

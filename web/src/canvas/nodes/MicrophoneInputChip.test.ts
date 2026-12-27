import { describe, expect, it } from "vitest";
import { inputChoices } from "./MicrophoneInputChip";

describe("inputChoices", () => {
  it("offers the system microphone, then every named one", () => {
    const labels = inputChoices(["Headset", "Desk"], "Desk", false).map((choice) => choice.label);
    expect(labels).toEqual(["System", "Headset", "Desk"]);
  });

  it("keeps a saved microphone that went away", () => {
    expect(inputChoices(["Headset"], "Desk", true).at(-1)).toEqual({
      value: "Desk",
      label: "Desk (not connected)",
    });
  });
});

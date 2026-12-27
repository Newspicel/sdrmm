import { describe, expect, it } from "vitest";
import type { PatchNode } from "../../lib/types";
import { choicesOf } from "./SpeakerOutputChip";
import {
  choiceOf,
  listenerOutputOf,
  outputOfChoice,
  serverOutputOf,
  speakerMasterOf,
  speakerOutputOf,
  speakerVolumeOf,
  underMaster,
  withSpeakerMaster,
  withSpeakerOutput,
  withSpeakerVolume,
} from "./speakerOutput";
import { deviceMissing } from "./useAudioDevices";

const speaker: PatchNode = {
  id: "s",
  kind: "speaker",
  data: { output: null, volumes: {}, master: 1 },
  position: { x: 0, y: 0 },
};

describe("speaker output", () => {
  it("keeps the picked output by name and clears it back to System", () => {
    const picked = withSpeakerOutput(speaker, "js8");
    expect(speakerOutputOf(picked)).toBe("js8");
    expect(speakerOutputOf(withSpeakerOutput(picked, null))).toBeNull();
  });

  it("keeps each wire's volume beside the output", () => {
    const quiet = withSpeakerVolume(withSpeakerOutput(speaker, "js8"), "ch", 0.25);
    expect(speakerVolumeOf(quiet, "ch")).toBe(0.25);
    expect(speakerVolumeOf(quiet, "other")).toBe(1);
    expect(speakerOutputOf(quiet)).toBe("js8");
    expect(speakerVolumeOf(withSpeakerVolume(quiet, "ch", 3), "ch")).toBe(1);
  });

  it("turns every wire down under the master, in decibels", () => {
    const quiet = withSpeakerMaster(speaker, 0.75);
    expect(speakerMasterOf(quiet)).toBe(0.75);
    expect(speakerMasterOf(withSpeakerMaster(quiet, 3))).toBe(1);
    expect(underMaster(0.5, 1)).toBe(0.5);
    expect(underMaster(0.5, 0.75)).toBe(0.25);
    expect(underMaster(0.5, 0)).toBe(0);
    expect(underMaster(0, 1)).toBe(0);
  });

  it("flags a saved output only once the names are known and it is gone", () => {
    const listed = { devices: [{ id: "a", name: "js8" }], named: true };
    expect(deviceMissing("js8", listed)).toBe(false);
    expect(deviceMissing("fldigi", listed)).toBe(true);
    expect(deviceMissing("fldigi", { devices: [], named: false })).toBe(false);
    expect(deviceMissing("fldigi", null)).toBe(false);
    expect(deviceMissing(null, listed)).toBe(false);
  });

  it("tells the server apart from this machine", () => {
    expect(serverOutputOf({ server: null })).toBeNull();
    expect(serverOutputOf({ server: "USB" })).toBe("USB");
    expect(serverOutputOf("USB")).toBeUndefined();
    expect(serverOutputOf(null)).toBeUndefined();
    expect(listenerOutputOf({ server: "USB" })).toBeNull();
    expect(listenerOutputOf("USB")).toBe("USB");
  });

  it("round-trips every output through its choice", () => {
    for (const output of [null, "USB", { server: null }, { server: "USB" }]) {
      expect(outputOfChoice(choiceOf(output))).toEqual(output);
    }
    expect(choiceOf("USB")).not.toBe(choiceOf({ server: "USB" }));
  });

  it("offers server cards after this machine's", () => {
    const labels = choicesOf(["Headphones"], ["USB"], null, false).map((choice) => choice.label);
    expect(labels).toEqual(["System", "Headphones", "Server", "Server: USB"]);
  });

  it("offers no server when it cannot list its cards", () => {
    const labels = choicesOf([], null, null, false).map((choice) => choice.label);
    expect(labels).toEqual(["System"]);
  });

  it("keeps a saved server card that went away", () => {
    const choices = choicesOf([], [], { server: "USB" }, true);
    expect(choices.at(-1)).toEqual({
      value: choiceOf({ server: "USB" }),
      label: "Server: USB (not connected)",
    });
  });
});

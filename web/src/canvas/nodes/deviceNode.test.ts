import { describe, expect, it } from "vitest";
import type { DeviceInfo, DeviceSet } from "../../lib/types";
import { deviceRefOf, laneCenterHz } from "./deviceNode";

function info(overrides: Partial<DeviceInfo>): DeviceInfo {
  return { driver: "rtlsdr", key: "0", label: "RTL-SDR", ...overrides };
}

describe("device references", () => {
  it("prefers the serial, falls back to the key", () => {
    expect(deviceRefOf(info({ serial: "00000001" }))).toEqual({
      backend: "rtlsdr",
      serial: "00000001",
    });
    expect(
      deviceRefOf(
        info({ driver: "soapy", key: "123456@DT", label: "Dual Tuner", serial: "123456" }),
      ),
    ).toEqual({ backend: "soapy", serial: "123456", key: "123456@DT" });
    expect(deviceRefOf(info({ driver: "virtual", key: "file:/rec/capture" }))).toEqual({
      backend: "virtual",
      key: "file:/rec/capture",
    });
  });
});

describe("lane centers", () => {
  it("reads where a lane is heard before where it is set", () => {
    const set = {
      settings: { center_hz: 100e6 },
      capabilities: {},
      virtual_lanes: [{ stream: 1, center_hz: 100.2e6 }],
    } as unknown as DeviceSet;
    expect([0, 1].map((stream) => laneCenterHz(set, stream))).toEqual([100e6, 100.2e6]);
    const heard = [
      { stream: 0, center_hz: 101e6 },
      { stream: 1, center_hz: 101.2e6 },
    ];
    expect([0, 1].map((stream) => laneCenterHz({ ...set, heard }, stream))).toEqual([
      101e6, 101.2e6,
    ]);
    expect(set.settings.center_hz).toBe(100e6);
  });
});

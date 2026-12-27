import { afterEach, describe, expect, it, vi } from "vitest";
import { inputIdOf, listDevices } from "./devices";

interface Listed {
  kind: string;
  deviceId: string;
  label: string;
}

/** The browser's devices, their names hidden until the page asked for the microphone. */
function devices(list: Listed[], hidden = false) {
  let shown = !hidden;
  const stop = vi.fn();
  const getUserMedia = vi.fn(async () => {
    shown = true;
    return { getTracks: () => [{ stop }] };
  });
  vi.stubGlobal("navigator", {
    mediaDevices: {
      enumerateDevices: async () =>
        list.map((device) => (shown ? device : { ...device, deviceId: "", label: "" })),
      getUserMedia,
    },
  });
  return { getUserMedia, stop };
}

const HEADSET: Listed = { kind: "audioinput", deviceId: "mic", label: "Headset" };

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("listDevices", () => {
  it("lists named devices of one kind and leaves the system aliases to System", async () => {
    devices([
      { kind: "audiooutput", deviceId: "default", label: "Default" },
      { kind: "audiooutput", deviceId: "communications", label: "Communications" },
      HEADSET,
      { kind: "audiooutput", deviceId: "a", label: "js8" },
    ]);
    expect(await listDevices("audiooutput")).toEqual({
      devices: [{ id: "a", name: "js8" }],
      named: true,
    });
    expect(await listDevices("audioinput")).toEqual({
      devices: [{ id: "mic", name: "Headset" }],
      named: true,
    });
  });

  it("says when the browser hides device names, with or without their ids", async () => {
    devices([{ kind: "audiooutput", deviceId: "a", label: "" }]);
    expect(await listDevices("audiooutput")).toEqual({ devices: [], named: false });
    devices([HEADSET], true);
    expect(await listDevices("audioinput")).toEqual({ devices: [], named: false });
  });
});

describe("inputIdOf", () => {
  it("finds a microphone by name without asking when names are shown", async () => {
    const { getUserMedia } = devices([HEADSET]);
    expect(await inputIdOf("Headset")).toBe("mic");
    expect(getUserMedia).not.toHaveBeenCalled();
  });

  it("asks for the microphone once where names are hidden, and lets it go", async () => {
    const { getUserMedia, stop } = devices([HEADSET], true);
    expect(await inputIdOf("Headset")).toBe("mic");
    expect(getUserMedia).toHaveBeenCalledOnce();
    expect(stop).toHaveBeenCalledOnce();
  });

  it("names a microphone that is gone", async () => {
    devices([HEADSET]);
    await expect(inputIdOf("Desk")).rejects.toThrow('Microphone "Desk" not found');
  });
});

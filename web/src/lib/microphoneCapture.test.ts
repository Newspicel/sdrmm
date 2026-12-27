import { afterEach, describe, expect, it, vi } from "vitest";
import { startCapture } from "./microphoneCapture";

function microphone() {
  const tracks = [{ stop: vi.fn() }, { stop: vi.fn() }];
  vi.stubGlobal("navigator", {
    mediaDevices: { getUserMedia: vi.fn(async () => ({ getTracks: () => tracks })) },
  });
  return tracks;
}

const contexts: FakeContext[] = [];

class FakeContext {
  readonly sampleRate = 44_100;
  readonly audioWorklet = { addModule: vi.fn(async () => undefined) };
  readonly close = vi.fn(async () => undefined);

  constructor(readonly options?: AudioContextOptions) {
    contexts.push(this);
  }

  createMediaStreamSource(): { connect: () => void; disconnect: () => void } {
    return { connect: vi.fn(), disconnect: vi.fn() };
  }
}

class FakeTap {
  readonly port: { onmessage: unknown } = { onmessage: null };
}

class RefusedTap extends FakeTap {
  constructor() {
    super();
    throw new Error("NotSupportedError");
  }
}

function blobUrls() {
  vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:capture");
  return vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => undefined);
}

afterEach(() => {
  contexts.length = 0;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("startCapture", () => {
  it("stops the microphone and closes the context when the tap cannot be built", async () => {
    const tracks = microphone();
    const revoked = blobUrls();
    vi.stubGlobal("AudioContext", FakeContext);
    vi.stubGlobal("AudioWorkletNode", RefusedTap);

    await expect(startCapture(() => undefined, null)).rejects.toThrow("NotSupportedError");

    for (const track of tracks) {
      expect(track.stop).toHaveBeenCalled();
    }
    expect(contexts[0]?.close).toHaveBeenCalled();
    expect(revoked).toHaveBeenCalledWith("blob:capture");
  });

  it("runs at the device rate and stops the microphone on stop", async () => {
    const tracks = microphone();
    blobUrls();
    vi.stubGlobal("AudioContext", FakeContext);
    vi.stubGlobal("AudioWorkletNode", FakeTap);

    const capture = await startCapture(() => undefined, null);

    expect(contexts[0]?.options?.sampleRate).toBeUndefined();
    expect(tracks[0]?.stop).not.toHaveBeenCalled();
    capture.stop();
    for (const track of tracks) {
      expect(track.stop).toHaveBeenCalled();
    }
    expect(contexts[0]?.close).toHaveBeenCalled();
  });

  it("opens the microphone picked by name", async () => {
    microphone();
    blobUrls();
    vi.stubGlobal("AudioContext", FakeContext);
    vi.stubGlobal("AudioWorkletNode", FakeTap);
    const devices = [{ kind: "audioinput", deviceId: "mic", label: "Headset" }];
    const getUserMedia = vi.fn(async () => ({ getTracks: () => [] }));
    Object.assign(navigator.mediaDevices, {
      enumerateDevices: async () => devices,
      getUserMedia,
    });

    (await startCapture(() => undefined, "Headset")).stop();

    expect(getUserMedia).toHaveBeenCalledExactlyOnceWith({
      audio: expect.objectContaining({ deviceId: { exact: "mic" } }),
    });
    await expect(startCapture(() => undefined, "Desk")).rejects.toThrow("not found");
  });
});

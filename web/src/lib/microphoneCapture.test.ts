import { afterEach, describe, expect, it, vi } from "vitest";
import { type CaptureWatch, startCapture } from "./microphoneCapture";

class FakeTrack extends EventTarget {
  readyState = "live";
  readonly stop = vi.fn();
}

function watch() {
  return {
    onEnded: vi.fn<CaptureWatch["onEnded"]>(),
    onRunning: vi.fn<CaptureWatch["onRunning"]>(),
  };
}

function microphone() {
  vi.stubGlobal("document", new EventTarget());
  const tracks = [new FakeTrack(), new FakeTrack()];
  vi.stubGlobal("navigator", {
    mediaDevices: { getUserMedia: vi.fn(async () => ({ getTracks: () => tracks })) },
  });
  return tracks;
}

const contexts: FakeContext[] = [];

class FakeContext extends EventTarget {
  static initialState = "running";
  state = FakeContext.initialState;
  readonly resume = vi.fn(async () => undefined);
  readonly sampleRate = 44_100;
  readonly audioWorklet = { addModule: vi.fn(async () => undefined) };
  readonly close = vi.fn(async () => undefined);

  constructor(readonly options?: AudioContextOptions) {
    super();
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
  FakeContext.initialState = "running";
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("startCapture", () => {
  it("stops the microphone and closes the context when the tap cannot be built", async () => {
    const tracks = microphone();
    const revoked = blobUrls();
    vi.stubGlobal("AudioContext", FakeContext);
    vi.stubGlobal("AudioWorkletNode", RefusedTap);

    await expect(startCapture(() => undefined, null, watch())).rejects.toThrow("NotSupportedError");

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

    const capture = await startCapture(() => undefined, null, watch());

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

    (await startCapture(() => undefined, "Headset", watch())).stop();

    expect(getUserMedia).toHaveBeenCalledExactlyOnceWith({
      audio: expect.objectContaining({ deviceId: { exact: "mic" } }),
    });
    await expect(startCapture(() => undefined, "Desk", watch())).rejects.toThrow("not found");
  });

  it("closes and says so when the microphone is unplugged", async () => {
    const tracks = microphone();
    blobUrls();
    vi.stubGlobal("AudioContext", FakeContext);
    vi.stubGlobal("AudioWorkletNode", FakeTap);
    const watched = watch();
    const capture = await startCapture(() => undefined, null, watched);

    tracks[0]?.dispatchEvent(new Event("ended"));
    capture.stop();

    expect(watched.onEnded).toHaveBeenCalledExactlyOnceWith(new Error("Microphone disconnected"));
    expect(contexts[0]?.close).toHaveBeenCalledOnce();
  });

  it("refuses a microphone unplugged while it opened", async () => {
    const tracks = microphone();
    blobUrls();
    vi.stubGlobal("AudioContext", FakeContext);
    vi.stubGlobal("AudioWorkletNode", FakeTap);
    for (const track of tracks) {
      track.readyState = "ended";
    }

    await expect(startCapture(() => undefined, null, watch())).rejects.toThrow("disconnected");
    expect(contexts[0]?.close).toHaveBeenCalledOnce();
  });

  it("resumes a suspended context on a gesture until it stops", async () => {
    microphone();
    blobUrls();
    vi.stubGlobal("AudioContext", FakeContext);
    vi.stubGlobal("AudioWorkletNode", FakeTap);
    FakeContext.initialState = "suspended";
    const watched = watch();
    const capture = await startCapture(() => undefined, null, watched);
    const context = contexts[0];
    expect(context?.resume).toHaveBeenCalledTimes(1);
    expect(watched.onRunning).toHaveBeenLastCalledWith(false);

    document.dispatchEvent(new Event("pointerdown"));
    expect(context?.resume).toHaveBeenCalledTimes(2);
    if (context !== undefined) {
      context.state = "running";
      context.dispatchEvent(new Event("statechange"));
    }
    expect(watched.onRunning).toHaveBeenLastCalledWith(true);

    capture.stop();
    document.dispatchEvent(new Event("keydown"));
    expect(context?.resume).toHaveBeenCalledTimes(2);
  });
});

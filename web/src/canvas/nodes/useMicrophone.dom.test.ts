import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Capture, CaptureWatch } from "../../lib/microphoneCapture";
import type { SendMode } from "../../lib/types";
import type { SdrSocket } from "../../lib/ws";
import { renderHook, update, waitFor } from "../../test/dom";
import { deferred } from "../../test/fakeServer";
import { type MicrophoneOptions, useMicrophone } from "./useMicrophone";

type OnFrame = (frame: Float32Array, peak: number) => void;

const startCapture = vi.hoisted(() =>
  vi.fn<(onFrame: OnFrame, input: string | null, watch: CaptureWatch) => Promise<Capture>>(),
);
const devices = vi.hoisted(() => ({ changed: new Set<() => void>() }));
vi.mock("../../lib/audio/devices", () => ({
  onDevicesSettled: (listener: () => void) => {
    devices.changed.add(listener);
    return () => devices.changed.delete(listener);
  },
}));
vi.mock("../../lib/microphoneCapture", () => ({ startCapture }));

interface Opened {
  frame: OnFrame;
  watch: CaptureWatch;
  stop: ReturnType<typeof vi.fn<() => void>>;
}

/** Lets every open succeed and lists the microphones opened, oldest first. */
function opens(): Opened[] {
  const opened: Opened[] = [];
  startCapture.mockImplementation(async (frame, _input, watch) => {
    const stop = vi.fn<() => void>();
    opened.push({ frame, watch, stop });
    return { stop };
  });
  return opened;
}

function options(send: SendMode, over: Partial<MicrophoneOptions> = {}): MicrophoneOptions {
  return { input: null, send, heard: true, held: false, ...over };
}

function microphone(initial: MicrophoneOptions) {
  const send = vi.fn();
  const socket = { send } as unknown as SdrSocket;
  return renderHook((held: MicrophoneOptions) => useMicrophone("mic", socket, held), initial).then(
    (hook) => ({ hook, send }),
  );
}

beforeEach(() => {
  startCapture.mockReset();
});

describe("useMicrophone", () => {
  it("stays closed while nothing hears it", async () => {
    opens();
    const { hook } = await microphone(options("continuous", { heard: false, held: true }));
    expect(startCapture).not.toHaveBeenCalled();
    expect(hook.current.live).toBe(false);
  });

  it("opens without a key outside push to talk", async () => {
    const opened = opens();
    const { hook } = await microphone(options("voice_activity"));
    expect(opened).toHaveLength(1);
    expect(hook.current.live).toBe(true);
    expect(hook.current.keyed).toBe(false);
  });

  it("keeps push to talk open and sends only while the key is down", async () => {
    const opened = opens();
    const { hook, send } = await microphone(options("push_to_talk"));
    const speak = () => opened[0]?.frame(new Float32Array(960), 0.5);
    expect(hook.current).toMatchObject({ keyed: false, live: false });
    speak();
    expect(send).not.toHaveBeenCalled();
    await update(() => hook.current.key());
    speak();
    expect(send).toHaveBeenCalledOnce();
    expect(hook.current).toMatchObject({ keyed: true, live: true });
    await update(() => hook.current.unkey());
    speak();
    expect(send).toHaveBeenCalledOnce();
    expect(hook.current).toMatchObject({ keyed: false, live: false });
    expect(opened).toHaveLength(1);
    expect(opened[0]?.stop).not.toHaveBeenCalled();
    await hook.rerender(options("push_to_talk", { heard: false }));
    expect(opened[0]?.stop).toHaveBeenCalledOnce();
  });

  it("lets go when the window loses focus, unless latched", async () => {
    opens();
    const { hook } = await microphone(options("push_to_talk"));
    await update(() => hook.current.key());
    await update(() => window.dispatchEvent(new Event("blur")));
    expect(hook.current).toMatchObject({ keyed: false, live: false });
    await update(() => hook.current.key(true));
    await update(() => window.dispatchEvent(new Event("blur")));
    expect(hook.current).toMatchObject({ keyed: true, latched: true, live: true });
  });

  it("forgets a latch once nothing hears it", async () => {
    const opened = opens();
    const { hook } = await microphone(options("push_to_talk"));
    await update(() => hook.current.key(true));
    await hook.rerender(options("push_to_talk", { heard: false }));
    await hook.rerender(options("push_to_talk"));
    expect(hook.current).toMatchObject({ keyed: false, latched: false, live: false });
    expect(opened).toHaveLength(2);
  });

  it("sends on the held talk key", async () => {
    const opened = opens();
    const { hook, send } = await microphone(options("push_to_talk"));
    await hook.rerender(options("push_to_talk", { held: true }));
    opened[0]?.frame(new Float32Array(960), 0.5);
    expect(send).toHaveBeenCalledOnce();
    expect(hook.current.keyed).toBe(true);
    await hook.rerender(options("push_to_talk"));
    opened[0]?.frame(new Float32Array(960), 0.5);
    expect(send).toHaveBeenCalledOnce();
  });

  it("sends each frame up the socket and shows the loudest once a tick", async () => {
    const opened = opens();
    const { hook, send } = await microphone(options("continuous"));
    for (const peak of [0.2, 0.5, 0.1]) {
      opened[0]?.frame(new Float32Array(960), peak);
    }
    expect(send).toHaveBeenCalledTimes(3);
    expect(send.mock.calls[0]?.[0]).toMatchObject({ type: "Speak", data: { node: "mic" } });
    expect(hook.current.level).toBe(0);
    await waitFor(() => expect(hook.current.level).toBe(0.5));
    await hook.rerender(options("continuous", { heard: false }));
    expect(hook.current.level).toBe(0);
  });

  it("says why it did not open, then tries again on the next key press", async () => {
    startCapture.mockRejectedValue(new Error("Permission denied"));
    const { hook } = await microphone(options("push_to_talk"));
    await update(() => hook.current.key());
    await waitFor(() => expect(hook.current.error).toBe("Permission denied"));
    expect(hook.current).toMatchObject({ keyed: false, live: false });
    const opened = opens();
    await update(() => hook.current.key());
    expect(opened).toHaveLength(1);
    expect(hook.current).toMatchObject({ error: null, live: true });
  });

  it("tries again on a new send mode after a failed open", async () => {
    startCapture.mockRejectedValue(new Error("Permission denied"));
    const { hook } = await microphone(options("voice_activity"));
    await waitFor(() => expect(hook.current.error).toBe("Permission denied"));
    expect(startCapture).toHaveBeenCalledOnce();
    const opened = opens();
    await hook.rerender(options("continuous"));
    expect(opened).toHaveLength(1);
    expect(hook.current).toMatchObject({ error: null, live: true });
  });

  it("goes dead when the open microphone is unplugged and reopens when devices change", async () => {
    const opened = opens();
    const { hook } = await microphone(options("continuous"));
    await update(() => opened[0]?.watch.onEnded(new Error("Microphone disconnected")));
    expect(hook.current).toMatchObject({ live: false, error: "Microphone disconnected" });

    await update(() => {
      for (const changed of devices.changed) changed();
    });
    expect(opened).toHaveLength(2);
    expect(hook.current).toMatchObject({ live: true, error: null });

    await update(() => {
      for (const changed of devices.changed) changed();
    });
    expect(opened).toHaveLength(2);
  });

  it("is not live while the browser withholds the audio", async () => {
    const opened = opens();
    const { hook } = await microphone(options("continuous"));
    await update(() => opened[0]?.watch.onRunning(false));
    expect(hook.current.live).toBe(false);
    await update(() => opened[0]?.watch.onRunning(true));
    expect(hook.current.live).toBe(true);
  });

  it("opens the other microphone when the picked one changes", async () => {
    const opened = opens();
    const { hook } = await microphone(options("continuous"));
    await hook.rerender(options("continuous", { input: "Headset" }));
    expect(opened[0]?.stop).toHaveBeenCalledOnce();
    expect(startCapture.mock.calls.map(([, input]) => input)).toEqual([null, "Headset"]);
  });

  it("stops a microphone that opens after nothing hears it", async () => {
    const late = deferred<Capture>();
    startCapture.mockReturnValue(late.promise);
    const { hook } = await microphone(options("push_to_talk"));
    await hook.rerender(options("push_to_talk", { heard: false }));
    const stop = vi.fn<() => void>();
    await update(() => late.resolve({ stop }));
    expect(stop).toHaveBeenCalledOnce();
    expect(hook.current.error).toBeNull();
  });
});

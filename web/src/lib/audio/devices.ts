export type AudioDeviceKind = "audioinput" | "audiooutput";

export interface AudioDevice {
  readonly id: string;
  readonly name: string;
}

export interface AudioDevices {
  readonly devices: readonly AudioDevice[];
  /// False while the browser hides device names until the page may use the microphone.
  readonly named: boolean;
}

const SETTLE_MS = 750;

const SYSTEM_ALIASES = new Set(["", "default", "communications"]);

export function outputsSupported(): boolean {
  return typeof AudioContext !== "undefined" && "setSinkId" in AudioContext.prototype;
}

/// Whether this browser lets a page pick a device of `kind`.
export function picksDevices(kind: AudioDeviceKind): boolean {
  return kind === "audiooutput"
    ? outputsSupported()
    : globalThis.navigator?.mediaDevices !== undefined;
}

export async function listDevices(kind: AudioDeviceKind): Promise<AudioDevices> {
  const media = globalThis.navigator?.mediaDevices;
  if (media === undefined) {
    return { devices: [], named: true };
  }
  const all = (await media.enumerateDevices()).filter((device) => device.kind === kind);
  return {
    devices: all
      .filter((device) => device.label !== "" && !SYSTEM_ALIASES.has(device.deviceId))
      .map((device) => ({ id: device.deviceId, name: device.label })),
    named: all.every((device) => device.label !== ""),
  };
}

export async function outputIdOf(name: string): Promise<string> {
  if (!outputsSupported()) {
    throw new Error("This browser plays only on the system output");
  }
  return idOf(await listDevices("audiooutput"), name, "Output");
}

/// Asks for the microphone first where the browser still hides its names.
export async function inputIdOf(name: string): Promise<string> {
  let listed = await listDevices("audioinput");
  if (!listed.named) {
    await revealDeviceNames();
    listed = await listDevices("audioinput");
  }
  return idOf(listed, name, "Microphone");
}

function idOf({ devices }: AudioDevices, name: string, what: string): string {
  const device = devices.find((candidate) => candidate.name === name);
  if (device === undefined) {
    throw new Error(`${what} "${name}" not found`);
  }
  return device.id;
}

/// A browser names audio devices only once the page may use the microphone; asking once and
/// closing the stream at once is the only way a page can earn that.
export async function revealDeviceNames(): Promise<void> {
  const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
  for (const track of stream.getTracks()) {
    track.stop();
  }
}

export function onDevicesChanged(listener: () => void): () => void {
  const devices = globalThis.navigator?.mediaDevices;
  devices?.addEventListener("devicechange", listener);
  return () => devices?.removeEventListener("devicechange", listener);
}

/// Calls `listener` once after a burst of device changes, when the browser lists what is left.
export function onDevicesSettled(listener: () => void): () => void {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const stop = onDevicesChanged(() => {
    clearTimeout(timer);
    timer = setTimeout(listener, SETTLE_MS);
  });
  return () => {
    clearTimeout(timer);
    stop();
  };
}

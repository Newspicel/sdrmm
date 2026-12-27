import { useCallback, useEffect, useState } from "react";
import {
  type AudioDeviceKind,
  type AudioDevices,
  listDevices,
  onDevicesChanged,
  picksDevices,
} from "../../lib/audio/devices";

export const SYSTEM_DEVICE = "System";

/** A saved device this machine no longer has, once its names are known. */
export function deviceMissing(name: string | null, listed: AudioDevices | null): boolean {
  return (
    name !== null &&
    listed !== null &&
    listed.named &&
    !listed.devices.some((candidate) => candidate.name === name)
  );
}

export interface ListedDevices {
  readonly listed: AudioDevices | null;
  readonly refresh: () => void;
}

export function useAudioDevices(kind: AudioDeviceKind): ListedDevices {
  const [listed, setListed] = useState<AudioDevices | null>(null);
  const refresh = useCallback(() => {
    if (!picksDevices(kind)) {
      return;
    }
    listDevices(kind)
      .then(setListed)
      .catch((err: unknown) => console.error("listing audio devices failed:", err));
  }, [kind]);
  useEffect(() => {
    refresh();
    return onDevicesChanged(refresh);
  }, [refresh]);
  return { listed, refresh };
}

import type { Options } from "../../components/controls";
import type { AutocompleteSuggestion } from "../../components/TextAutocomplete";
import { POSITION_LIMITS } from "../../lib/limits";
import type { PositionSource, SerialDeviceInfo } from "../../lib/types";

export type GpsTab = "receiver" | "network" | "fixed" | "phone";

export function gpsTabs(): Options<GpsTab> {
  return [
    {
      value: "receiver",
      label: "Receiver",
      title: "A GPS receiver on a serial or USB port, read as NMEA",
    },
    { value: "network", label: "Network", title: "A gpsd daemon on this machine or another one" },
    {
      value: "fixed",
      label: "Fixed",
      title: "A place typed in once, for a station that never moves",
    },
    { value: "phone", label: "Phone", title: "A paired phone's position and heading" },
  ];
}

export function validHostPort(address: string): boolean {
  const separator = address.lastIndexOf(":");
  if (separator <= 0) {
    return false;
  }
  const host = address.slice(0, separator);
  const port = Number(address.slice(separator + 1));
  if (!Number.isInteger(port) || port < 1 || port > 65_535) {
    return false;
  }
  if (host.startsWith("[") || host.endsWith("]")) {
    try {
      const parsed = new URL(`http://${host}`);
      return parsed.hostname.startsWith("[") && parsed.hostname.endsWith("]");
    } catch {
      return false;
    }
  }
  return /^[a-z0-9._-]+$/i.test(host);
}

export function nmeaSuggestion(device: SerialDeviceInfo): AutocompleteSuggestion {
  const description = device.product ?? device.manufacturer;
  if (description == null) {
    return { value: device.path };
  }
  const serial = device.serial == null ? "" : ` · ${device.serial}`;
  return { value: device.path, detail: `${description}${serial}` };
}

export function serialDetail(device: SerialDeviceInfo): string {
  return [device.product ?? device.manufacturer, device.serial]
    .filter((part): part is string => part != null && part !== "")
    .join(" · ");
}

export function filterNmeaDevices(
  devices: readonly SerialDeviceInfo[],
  query: string,
): readonly SerialDeviceInfo[] {
  const needle = query.trim().toLowerCase();
  if (needle === "") {
    return devices;
  }
  return devices.filter((device) =>
    [device.path, device.product, device.manufacturer, device.serial]
      .filter((part): part is string => part != null)
      .some((part) => part.toLowerCase().includes(needle)),
  );
}

export const DEFAULT_NMEA_BAUD = POSITION_LIMITS.nmea_baud;
export const DEFAULT_NMEA_INTERVAL_MS = POSITION_LIMITS.nmea_interval_ms;

export function nmeaSource(path: string): PositionSource {
  return {
    type: "nmea",
    device: path,
    baud: DEFAULT_NMEA_BAUD,
    update_interval_ms: DEFAULT_NMEA_INTERVAL_MS,
  };
}

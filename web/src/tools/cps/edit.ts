import type {
  Codeplug,
  CodeplugChannel,
  CodeplugContact,
  CodeplugKey,
  KeyKind,
  Tone,
} from "../../lib/types";
import { inMode } from "./entries";

export const KEY_KINDS: { value: KeyKind; label: string; digits: number }[] = [
  { value: "arc4", label: "ARC4", digits: 10 },
  { value: "aes128", label: "AES128", digits: 32 },
  { value: "aes256", label: "AES256", digits: 64 },
];

export const MAX_DMR_ID = 0xff_ffff;

export function parseHz(text: string): number | null {
  const mhz = Number(text.trim().replace(",", "."));
  return text.trim() !== "" && Number.isFinite(mhz) && mhz > 0 ? Math.round(mhz * 1_000_000) : null;
}

/** A shift in MHz, signed, or none. */
export function parseShift(text: string): number | null {
  const mhz = Number(text.trim().replace(",", ".").replace("−", "-"));
  return Number.isFinite(mhz) ? Math.round(mhz * 1_000_000) : null;
}

export function parseWhole(text: string, min: number, max: number): number | null {
  const number = Number(text.trim());
  return /^\d+$/.test(text.trim()) && number >= min && number <= max ? number : null;
}

/** Null for no tone, undefined for text that is none. */
export function parseTone(text: string): Tone | null | undefined {
  const tone = text.trim().toUpperCase().replace(",", ".");
  if (tone === "") {
    return null;
  }
  const dcs = /^D([0-7]{3})([NI]?)$/.exec(tone);
  if (dcs !== null) {
    return { kind: "dcs", code: Number(dcs[1]), inverted: dcs[2] === "I" };
  }
  const hertz = /^\d{2,3}(\.\d)?$/.test(tone) ? Number(tone) : 0;
  return hertz >= 60 && hertz <= 260
    ? { kind: "ctcss", decihertz: Math.round(hertz * 10) }
    : undefined;
}

/** The key without spaces, or null when it is not the hex its kind takes. */
export function parseKey(text: string, kind: KeyKind): string | null {
  const hex = text.replace(/\s/g, "").toUpperCase();
  const digits = KEY_KINDS.find((entry) => entry.value === kind)?.digits;
  return hex.length === digits && /^[0-9A-F]+$/.test(hex) ? hex : null;
}

export function withChannel(
  codeplug: Codeplug,
  index: number,
  change: Partial<CodeplugChannel>,
): Codeplug {
  const channels = (codeplug.channels ?? []).map((channel, at) => {
    if (at !== index) {
      return channel;
    }
    return change.mode === undefined || change.mode === channel.mode
      ? { ...channel, ...change }
      : inMode(channel, change.mode);
  });
  return { ...codeplug, channels };
}

export function withKey(codeplug: Codeplug, index: number, change: Partial<CodeplugKey>): Codeplug {
  const keys = (codeplug.keys ?? []).map((key, at) => (at === index ? { ...key, ...change } : key));
  return { ...codeplug, keys };
}

export function withContact(
  codeplug: Codeplug,
  index: number,
  change: Partial<CodeplugContact>,
): Codeplug {
  const contacts = (codeplug.contacts ?? []).map((contact, at) =>
    at === index ? { ...contact, ...change } : contact,
  );
  return { ...codeplug, contacts };
}

export function keyInUse(codeplug: Codeplug, name: string): boolean {
  return (codeplug.channels ?? []).some(
    (channel) => channel.mode === "dmr" && channel.key === name,
  );
}

export function contactInUse(codeplug: Codeplug, name: string): boolean {
  return (
    (codeplug.channels ?? []).some(
      (channel) => channel.mode === "dmr" && channel.contact === name,
    ) || (codeplug.group_lists ?? []).some((list) => (list.contacts ?? []).includes(name))
  );
}

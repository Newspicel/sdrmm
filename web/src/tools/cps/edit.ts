import type {
  Codeplug,
  CodeplugChannel,
  CodeplugContact,
  CodeplugKey,
  KeyKind,
} from "../../lib/types";

export const KEY_KINDS: { value: KeyKind; label: string; digits: number }[] = [
  { value: "arc4", label: "ARC4", digits: 10 },
  { value: "aes128", label: "AES128", digits: 32 },
  { value: "aes256", label: "AES256", digits: 64 },
];

export function parseHz(text: string): number | null {
  const mhz = Number(text.trim().replace(",", "."));
  return text.trim() !== "" && Number.isFinite(mhz) && mhz > 0 ? Math.round(mhz * 1_000_000) : null;
}

export function parseWhole(text: string, min: number, max: number): number | null {
  const number = Number(text.trim());
  return /^\d+$/.test(text.trim()) && number >= min && number <= max ? number : null;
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
  const channels = (codeplug.channels ?? []).map((channel, at) =>
    at === index ? { ...channel, ...change } : channel,
  );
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

import type { Codeplug, CpsUser } from "../lib/types";
import type { Compute } from "./engine";
import {
  checkedName,
  checkModel,
  checkNote,
  newId,
  Refused,
  unusedName,
  userFrom,
  withoutKeys,
} from "./library";
import type { Change, DeviceRow, GroupRow, Tables } from "./tables";

const FORMAT = "sdrmm-cps";
const VERSION = 1;

interface FiledCodeplug {
  id: number;
  name: string;
  model_id: string;
  device_id?: number | null;
  user_id?: number | null;
  codeplug: Codeplug;
  /** The radio's own bytes, base64. */
  image?: string;
}

interface CpsFile {
  format: typeof FORMAT;
  version: typeof VERSION;
  codeplugs: FiledCodeplug[];
  users?: CpsUser[];
  devices?: DeviceRow[];
  groups?: GroupRow[];
}

export interface Download {
  name: string;
  text: string;
}

function encode(bytes: Uint8Array): string {
  let text = "";
  for (const byte of bytes) {
    text += String.fromCharCode(byte);
  }
  return btoa(text);
}

function decode(text: string): Uint8Array<ArrayBuffer> {
  return Uint8Array.from(atob(text), (char) => char.charCodeAt(0));
}

function fileName(name: string): string {
  return `${name.replace(/[^\p{L}\p{N}._-]+/gu, "-").replace(/^[-.]+|-+$/g, "") || "codeplug"}.json`;
}

function filed(name: string, file: Omit<CpsFile, "format" | "version">): Download {
  const text = JSON.stringify({ format: FORMAT, version: VERSION, ...file });
  return { name: fileName(name), text };
}

/** The image holds the keys too, so a file without keys goes without it. */
export async function codeplugFile(tables: Tables, id: number, keys: boolean): Promise<Download> {
  const row = await tables.get("codeplugs", id);
  if (row === undefined) {
    throw new Refused(404, `no codeplug with id ${id}`);
  }
  const { name, model_id } = row;
  const image = keys ? (await tables.get("images", id))?.image : undefined;
  const codeplug = keys ? row.codeplug : withoutKeys(row.codeplug);
  return filed(name, {
    codeplugs: [{ id, name, model_id, codeplug, image: image && encode(image) }],
  });
}

export async function libraryFile(tables: Tables): Promise<Download> {
  const [users, devices, groups, codeplugs, images] = await Promise.all([
    tables.all("users"),
    tables.all("devices"),
    tables.all("groups"),
    tables.all("codeplugs"),
    tables.all("images"),
  ]);
  const held = new Map(images.map(({ id, image }) => [id, image]));
  return filed(`sdrmm-cps-${new Date().toISOString().slice(0, 10)}`, {
    users,
    devices,
    groups,
    codeplugs: codeplugs.map(({ id, name, model_id, device_id, user_id, codeplug }) => {
      const image = held.get(id);
      return {
        id,
        name,
        model_id,
        device_id,
        user_id,
        codeplug,
        image: image && encode(image),
      };
    }),
  });
}

function parse(text: string): CpsFile {
  let file: Partial<CpsFile> | null;
  try {
    file = JSON.parse(text);
  } catch {
    throw new Refused(400, "that is no codeplug file");
  }
  if (file?.format !== FORMAT || !Array.isArray(file.codeplugs)) {
    throw new Refused(400, "that is no codeplug file");
  }
  if (file.version !== VERSION) {
    throw new Refused(400, `file version ${file.version} is not supported`);
  }
  return file as CpsFile;
}

/** Gives every row a new id and a free name, so nothing in the library is replaced. */
function renamed<Row extends { id: number; name: string }>(
  rows: readonly Row[],
  held: readonly { name: string }[],
): { rows: Row[]; ids: Map<number, number> } {
  const taken = new Set(held.map((row) => row.name));
  const ids = new Map<number, number>();
  const added = rows.map((row) => {
    const name = unusedName(row.name, taken);
    const id = newId();
    taken.add(name);
    ids.set(row.id, id);
    return { ...row, id, name };
  });
  return { rows: added, ids };
}

function moved(ids: Map<number, number>, id: number | null | undefined): number | undefined {
  return id == null ? undefined : ids.get(id);
}

/** A file is not ours to trust: a bad row would break the library for good. */
function checkedDevice(row: DeviceRow, compute: Compute): DeviceRow {
  checkNote(row.note);
  checkModel(row.model_id, compute);
  return { ...row, name: checkedName(row.name) };
}

function checkedGroup(row: GroupRow): GroupRow {
  if (!Array.isArray(row.device_ids)) {
    throw new Refused(400, "a group in the file has no radio list");
  }
  return { ...row, name: checkedName(row.name) };
}

/** Adds what the file holds and returns the first codeplug's new id. */
export async function openFile(
  tables: Tables,
  compute: Compute,
  text: string,
): Promise<number | null> {
  const file = parse(text);
  const [heldUsers, heldDevices, heldGroups] = await Promise.all([
    tables.all("users"),
    tables.all("devices"),
    tables.all("groups"),
  ]);
  const users = renamed(
    (file.users ?? []).map((row) => userFrom(row.id, row.created_at, row)),
    heldUsers,
  );
  const devices = renamed(
    (file.devices ?? []).map((row) => checkedDevice(row, compute)),
    heldDevices,
  );
  const groups = renamed((file.groups ?? []).map(checkedGroup), heldGroups);
  const codeplugs = renamed(file.codeplugs, []);
  const at = new Date().toISOString();
  const changes: Change[] = [
    ...users.rows.map((put): Change => ({ table: "users", put })),
    ...devices.rows.map(
      (row): Change => ({
        table: "devices",
        put: { ...row, owner_id: moved(users.ids, row.owner_id) },
      }),
    ),
    ...groups.rows.map(
      (row): Change => ({
        table: "groups",
        put: {
          ...row,
          codeplug_id: moved(codeplugs.ids, row.codeplug_id),
          device_ids: row.device_ids.flatMap((id) => devices.ids.get(id) ?? []),
        },
      }),
    ),
  ];
  for (const [index, { image, ...row }] of codeplugs.rows.entries()) {
    const { model_id, codeplug } = row;
    const put = {
      ...row,
      name: checkedName(file.codeplugs[index]?.name ?? ""),
      device_id: moved(devices.ids, row.device_id),
      user_id: moved(users.ids, row.user_id),
      counts: compute("check", { model_id, codeplug }),
      created_at: at,
      updated_at: at,
    };
    changes.push({ table: "codeplugs", put });
    if (image !== undefined) {
      changes.push({ table: "images", put: { id: row.id, image: decode(image) } });
    }
  }
  await tables.apply(changes);
  return codeplugs.rows[0]?.id ?? null;
}

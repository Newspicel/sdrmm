import type {
  Codeplug,
  CpsCodeplugDetail,
  CpsCodeplugRequest,
  CpsConvertRequest,
  CpsConvertResponse,
  CpsDeviceRequest,
  CpsGroupRadioRequest,
  CpsGroupRequest,
  CpsLibraryResponse,
  CpsMergeRequest,
  CpsUser,
  CpsUserRequest,
} from "../lib/types";
import type { Compute, Crew } from "./engine";
import type { Change, CodeplugRow, DeviceRow, GroupRow, Table, Tables } from "./tables";

const MAX_NAME = 64;
const MAX_NOTE = 512;
const MAX_DMR_ID = 0xff_ffff;

/** A refusal with the status the server's API gives it. */
export class Refused extends Error {
  readonly status: number;

  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

const NOUNS: Record<Table, string> = {
  users: "operator",
  devices: "radio",
  codeplugs: "codeplug",
  images: "image",
  groups: "group",
};

const byName = (a: { name: string }, b: { name: string }) => a.name.localeCompare(b.name);
const now = () => new Date().toISOString();

let lastId = 0;

/** Two tabs may add at once, so an id is a time and not a count. */
export function newId(): number {
  lastId = Math.max(lastId + 1, Date.now() * 1000 + Math.floor(Math.random() * 1000));
  return lastId;
}

export function checkedName(name: string): string {
  const trimmed = name.trim();
  if (trimmed === "" || Array.from(trimmed).length > MAX_NAME) {
    throw new Refused(400, `a name takes 1 to ${MAX_NAME} characters`);
  }
  return trimmed;
}

export function checkNote(note: string | null | undefined): void {
  if (note != null && Array.from(note).length > MAX_NOTE) {
    throw new Refused(400, `a note takes up to ${MAX_NOTE} characters`);
  }
}

function checkDmrId(id: number | null | undefined): void {
  if (id != null && !(Number.isInteger(id) && id > 0 && id <= MAX_DMR_ID)) {
    throw new Refused(400, `a DMR ID is a number from 1 to ${MAX_DMR_ID}`);
  }
}

export function checkModel(id: string, compute: Compute): void {
  if (!compute("models", {}).models.some((model) => model.id === id)) {
    throw new Refused(404, `no radio model with id ${id}`);
  }
}

export function userFrom(id: number, created_at: string, request: CpsUserRequest): CpsUser {
  checkDmrId(request.dmr_id);
  checkNote(request.note);
  return { ...request, id, name: checkedName(request.name), created_at };
}

/** The operators, radios, codeplugs and groups this browser keeps. */
export class Library {
  readonly #tables: Tables;
  readonly #compute: Compute;

  constructor(tables: Tables, compute: Compute) {
    this.#tables = tables;
    this.#compute = compute;
  }

  async #row<T extends Table>(table: T, id: number) {
    const row = await this.#tables.get(table, id);
    if (row === undefined) {
      throw new Refused(404, `no ${NOUNS[table]} with id ${id}`);
    }
    return row;
  }

  async #freeName(table: "users" | "devices" | "groups", name: string, id: number) {
    const rows = await this.#tables.all(table);
    if (rows.some((row) => row.name === name && row.id !== id)) {
      throw new Refused(409, "that name is taken");
    }
  }

  async #known(table: "users" | "devices" | "codeplugs", id: number | null | undefined) {
    if (id != null) {
      await this.#row(table, id);
    }
  }

  async view(): Promise<CpsLibraryResponse> {
    const [users, devices, codeplugs, groups] = await Promise.all([
      this.#tables.all("users"),
      this.#tables.all("devices"),
      this.#tables.all("codeplugs"),
      this.#tables.all("groups"),
    ]);
    return {
      users: users.toSorted(byName),
      devices: devices.toSorted(byName).map(({ written: _written, ...device }) => device),
      codeplugs: codeplugs
        .toSorted((a, b) => b.updated_at.localeCompare(a.updated_at))
        .map(({ codeplug: _codeplug, ...info }) => info),
      groups: await Promise.all(
        groups.toSorted(byName).map(async (row) => {
          const { device_ids: _device_ids, ...group } = row;
          const crew = await this.#crew(row);
          const states = this.#compute("states", { crew });
          return {
            ...group,
            radios: crew.radios.map(({ device_id }, at) => ({
              device_id,
              state: states[at] ?? "no_codeplug",
            })),
          };
        }),
      ),
    };
  }

  async addUser(request: CpsUserRequest): Promise<number> {
    const user = userFrom(newId(), now(), request);
    await this.#freeName("users", user.name, user.id);
    await this.#tables.apply([{ table: "users", put: user }]);
    return user.id;
  }

  async saveUser(id: number, request: CpsUserRequest): Promise<CpsUser> {
    const old = await this.#row("users", id);
    const user = userFrom(id, old.created_at, request);
    await this.#freeName("users", user.name, id);
    await this.#tables.apply([{ table: "users", put: user }]);
    return user;
  }

  async removeUser(id: number): Promise<void> {
    await this.#row("users", id);
    const [devices, codeplugs] = await Promise.all([
      this.#tables.all("devices"),
      this.#tables.all("codeplugs"),
    ]);
    await this.#tables.apply([
      { table: "users", remove: id },
      ...devices
        .filter((device) => device.owner_id === id)
        .map((device): Change => ({ table: "devices", put: { ...device, owner_id: null } })),
      ...codeplugs
        .filter((row) => row.user_id === id)
        .map((row): Change => ({ table: "codeplugs", put: { ...row, user_id: null } })),
    ]);
  }

  user(id: number): Promise<CpsUser> {
    return this.#row("users", id);
  }

  async addDevice(request: CpsDeviceRequest): Promise<number> {
    checkModel(request.model_id, this.#compute);
    checkNote(request.note);
    await this.#known("users", request.owner_id);
    const id = newId();
    const name = checkedName(request.name);
    await this.#freeName("devices", name, id);
    await this.#tables.apply([
      { table: "devices", put: { ...request, id, name, created_at: now() } },
    ]);
    return id;
  }

  async removeDevice(id: number): Promise<void> {
    await this.#row("devices", id);
    const [codeplugs, groups] = await Promise.all([
      this.#tables.all("codeplugs"),
      this.#tables.all("groups"),
    ]);
    await this.#tables.apply([
      { table: "devices", remove: id },
      ...codeplugs
        .filter((row) => row.device_id === id)
        .map((row): Change => ({ table: "codeplugs", put: { ...row, device_id: null } })),
      ...groups
        .filter((group) => group.device_ids.includes(id))
        .map(
          (group): Change => ({
            table: "groups",
            put: { ...group, device_ids: group.device_ids.filter((device) => device !== id) },
          }),
        ),
    ]);
  }

  /** What the radio with that id was last written with, or nothing once a write has begun. */
  async setWritten(id: number, written: { port: string; codeplug: string } | null) {
    const device = await this.#row("devices", id);
    const { written: _, written_at: __, ...rest } = device;
    const put: DeviceRow =
      written === null
        ? rest
        : { ...rest, port: written.port, written: written.codeplug, written_at: now() };
    await this.#tables.apply([{ table: "devices", put }]);
  }

  async codeplug(id: number): Promise<CpsCodeplugDetail> {
    return this.#row("codeplugs", id);
  }

  async image(id: number): Promise<Uint8Array<ArrayBuffer> | undefined> {
    return (await this.#tables.get("images", id))?.image;
  }

  async addCodeplug(request: CpsCodeplugRequest, image?: Uint8Array<ArrayBuffer>): Promise<number> {
    const id = newId();
    const at = now();
    const row = await this.#codeplugRow(id, at, at, request);
    const changes: Change[] = [{ table: "codeplugs", put: row }];
    if (image !== undefined) {
      changes.push({ table: "images", put: { id, image } });
    }
    await this.#tables.apply(changes);
    return id;
  }

  async saveCodeplug(id: number, request: CpsCodeplugRequest): Promise<CpsCodeplugDetail> {
    const old = await this.#row("codeplugs", id);
    const row = await this.#codeplugRow(id, old.created_at, now(), request);
    await this.#tables.apply([{ table: "codeplugs", put: row }]);
    return row;
  }

  async #codeplugRow(
    id: number,
    created_at: string,
    updated_at: string,
    request: CpsCodeplugRequest,
  ): Promise<CodeplugRow> {
    const name = checkedName(request.name);
    const { model_id, codeplug } = request;
    await this.#known("users", request.user_id);
    await this.#known("devices", request.device_id);
    const counts = this.#compute("check", { model_id, codeplug });
    return { ...request, id, name, counts, created_at, updated_at };
  }

  async removeCodeplug(id: number): Promise<void> {
    await this.#row("codeplugs", id);
    const groups = await this.#tables.all("groups");
    await this.#tables.apply([
      { table: "codeplugs", remove: id },
      { table: "images", remove: id },
      ...groups
        .filter((group) => group.codeplug_id === id)
        .map((group): Change => ({ table: "groups", put: { ...group, codeplug_id: null } })),
    ]);
  }

  async convert(id: number, request: CpsConvertRequest): Promise<CpsConvertResponse> {
    const source = await this.#row("codeplugs", id);
    const target_model_id = request.target_model_id;
    const user = request.user_id == null ? null : await this.user(request.user_id);
    const converted = this.#compute("convert", {
      codeplug: source.codeplug,
      target_model_id,
      user,
    });
    if (request.store !== true) {
      return converted;
    }
    const { models } = this.#compute("models", {});
    const model = models.find((entry) => entry.id === target_model_id)?.model ?? target_model_id;
    const stored_id = await this.addCodeplug({
      name: request.name ?? Array.from(`${source.name} → ${model}`).slice(-MAX_NAME).join(""),
      model_id: target_model_id,
      device_id: request.device_id,
      user_id: request.user_id,
      codeplug: converted.codeplug,
    });
    return { ...converted, stored_id };
  }

  async merge(id: number, request: CpsMergeRequest): Promise<CpsConvertResponse> {
    const target = await this.#row("codeplugs", id);
    const source = await this.#row("codeplugs", request.source_id);
    const merged = this.#compute("merge", {
      model_id: target.model_id,
      codeplug: target.codeplug,
      source_model_id: source.model_id,
      source: source.codeplug,
      mode: request.mode,
      parts: request.parts,
    });
    await this.saveCodeplug(id, { ...target, codeplug: merged.codeplug });
    return { ...merged, stored_id: id };
  }

  async addGroup(request: CpsGroupRequest): Promise<number> {
    const id = newId();
    await this.#putGroup({ ...request, id, created_at: now() });
    return id;
  }

  async saveGroup(id: number, request: CpsGroupRequest): Promise<void> {
    const { created_at } = await this.#row("groups", id);
    await this.#putGroup({ ...request, id, created_at });
  }

  async #putGroup(request: CpsGroupRequest & { id: number; created_at: string }) {
    const name = checkedName(request.name);
    await this.#freeName("groups", name, request.id);
    await this.#known("codeplugs", request.codeplug_id);
    const device_ids = [...new Set(request.device_ids ?? [])];
    for (const device of device_ids) {
      await this.#known("devices", device);
    }
    await this.#tables.apply([{ table: "groups", put: { ...request, name, device_ids } }]);
  }

  async removeGroup(id: number): Promise<void> {
    await this.#row("groups", id);
    await this.#tables.apply([{ table: "groups", remove: id }]);
  }

  /** Adds a person and their radio, or takes the ones already here. */
  async addGroupRadio(id: number, request: CpsGroupRadioRequest): Promise<number> {
    checkModel(request.model_id, this.#compute);
    checkDmrId(request.dmr_id);
    const name = checkedName(request.name);
    const group = await this.#row("groups", id);
    const [users, devices] = await Promise.all([
      this.#tables.all("users"),
      this.#tables.all("devices"),
    ]);
    const person = users.find((user) => user.name === name);
    const owner: CpsUser = {
      ...(person ?? { id: newId(), name, created_at: now() }),
      dmr_id: request.dmr_id,
    };
    const spare = devices.find(
      (device) =>
        device.owner_id === owner.id &&
        device.model_id === request.model_id &&
        !group.device_ids.includes(device.id),
    );
    const device: DeviceRow = spare ?? {
      id: newId(),
      name: unusedName(name, new Set(devices.map((entry) => entry.name))),
      model_id: request.model_id,
      owner_id: owner.id,
      created_at: now(),
    };
    await this.#tables.apply([
      { table: "users", put: owner },
      { table: "devices", put: device },
      { table: "groups", put: { ...group, device_ids: [...group.device_ids, device.id] } },
    ]);
    return device.id;
  }

  async #crew(group: GroupRow): Promise<Crew> {
    const [users, devices, shared] = await Promise.all([
      this.#tables.all("users"),
      this.#tables.all("devices"),
      group.codeplug_id == null ? null : this.codeplug(group.codeplug_id),
    ]);
    return {
      shared: shared?.codeplug ?? null,
      radios: devices
        .filter((device) => group.device_ids.includes(device.id))
        .toSorted(byName)
        .map((device) => ({
          device_id: device.id,
          model_id: device.model_id,
          owner: users.find((user) => user.id === device.owner_id) ?? null,
          written: device.written ?? null,
        })),
    };
  }

  /** What one radio of a group should hold. */
  async share(id: number, device_id: number) {
    const group = await this.#row("groups", id);
    const { model_id } = await this.#row("devices", device_id);
    const crew = await this.#crew(group);
    const { codeplug, report } = this.#compute("share", { crew, device_id });
    return { model_id, codeplug_id: group.codeplug_id ?? 0, codeplug, report };
  }
}

export function unusedName(name: string, taken: ReadonlySet<string>): string {
  let free = name;
  for (let count = 2; taken.has(free); count += 1) {
    const suffix = ` ${count}`;
    free =
      Array.from(name)
        .slice(0, MAX_NAME - suffix.length)
        .join("") + suffix;
  }
  return free;
}

/** The codeplug without its encryption keys, and without the channels' links to them. */
export function withoutKeys(codeplug: Codeplug): Codeplug {
  return {
    ...codeplug,
    keys: [],
    channels: (codeplug.channels ?? []).map((channel) =>
      channel.mode === "dmr" ? { ...channel, key: null } : channel,
    ),
  };
}

import { describe, expect, it } from "vitest";
import { codeplug, fakeCompute, memoryTables } from "../test/programmer";
import { Library, newId, withoutKeys } from "./library";

const library = () => new Library(memoryTables(), fakeCompute);

describe("browser library", () => {
  it("never gives an id twice", () => {
    const ids = Array.from({ length: 1000 }, newId);
    expect(new Set(ids).size).toBe(ids.length);
    expect(ids.every(Number.isSafeInteger)).toBe(true);
  });

  it("refuses a name that is empty, long or taken, and a DMR ID out of range", async () => {
    const lib = library();
    await lib.addUser({ name: " Ann " });
    await expect(lib.addUser({ name: "Ann" })).rejects.toMatchObject({ status: 409 });
    await expect(lib.addUser({ name: " " })).rejects.toMatchObject({ status: 400 });
    await expect(lib.addUser({ name: "a".repeat(65) })).rejects.toMatchObject({ status: 400 });
    await expect(lib.addUser({ name: "Bob", dmr_id: 0 })).rejects.toMatchObject({ status: 400 });
    expect((await lib.view()).users.map((user) => user.name)).toEqual(["Ann"]);
  });

  it("lets go of a removed operator, radio and codeplug everywhere", async () => {
    const lib = library();
    const user = await lib.addUser({ name: "Ann" });
    const device = await lib.addDevice({ name: "Radio", model_id: "rt4d", owner_id: user });
    const plug = await lib.addCodeplug(
      { name: "A", model_id: "rt4d", device_id: device, user_id: user, codeplug: codeplug() },
      Uint8Array.of(1),
    );
    await lib.addGroup({ name: "Crew", codeplug_id: plug, device_ids: [device] });

    await lib.removeUser(user);
    expect((await lib.view()).devices[0]?.owner_id).toBeNull();
    expect((await lib.view()).codeplugs[0]?.user_id).toBeNull();
    await lib.removeDevice(device);
    expect((await lib.view()).groups[0]?.radios).toEqual([]);
    expect((await lib.view()).codeplugs[0]?.device_id).toBeNull();
    await lib.removeCodeplug(plug);
    expect((await lib.view()).groups[0]?.codeplug_id).toBeNull();
    expect(await lib.image(plug)).toBeUndefined();
  });

  it("keeps the radio image when a codeplug is edited", async () => {
    const lib = library();
    const request = { name: "A", model_id: "rt4d", codeplug: codeplug() };
    const id = await lib.addCodeplug(request, Uint8Array.of(7));
    await lib.saveCodeplug(id, { ...request, name: "B" });
    expect((await lib.codeplug(id)).name).toBe("B");
    expect(await lib.image(id)).toEqual(Uint8Array.of(7));
  });

  it("names a converted copy after its radio and leaves the source alone", async () => {
    const lib = library();
    const id = await lib.addCodeplug({ name: "A", model_id: "rt4d", codeplug: codeplug() });
    const request = { target_model_id: "d890uv", store: true };
    const { stored_id } = await lib.convert(id, request);
    expect(await lib.codeplug(stored_id ?? 0)).toMatchObject({ name: "A → d890uv" });
    expect((await lib.codeplug(id)).model_id).toBe("rt4d");
  });

  it("takes the person and the spare radio already here into a group", async () => {
    const lib = library();
    const group = await lib.addGroup({ name: "Crew" });
    const ann = { name: "Ann", model_id: "rt4d", dmr_id: 1 };
    const first = await lib.addGroupRadio(group, ann);
    const second = await lib.addGroupRadio(group, { ...ann, dmr_id: 2 });
    const other = await lib.addGroup({ name: "Other" });
    expect(await lib.addGroupRadio(other, ann)).toBe(first);
    const { users, devices } = await lib.view();
    expect(users).toHaveLength(1);
    expect(devices.map(({ id, name }) => [id, name])).toEqual([
      [first, "Ann"],
      [second, "Ann 2"],
    ]);
  });

  it("follows what each radio of a group was last written with", async () => {
    const lib = library();
    const plug = await lib.addCodeplug({ name: "A", model_id: "rt4d", codeplug: codeplug() });
    const group = await lib.addGroup({ name: "Crew", codeplug_id: plug });
    const device = await lib.addGroupRadio(group, { name: "Ann", model_id: "rt4d", dmr_id: 1 });
    const state = async () => (await lib.view()).groups[0]?.radios[0]?.state;
    expect(await state()).toBe("new");
    await lib.setWritten(device, { port: "1", codeplug: JSON.stringify(codeplug()) });
    expect(await state()).toBe("current");
    expect((await lib.view()).devices[0]).not.toHaveProperty("written");
    await lib.setWritten(device, null);
    expect(await state()).toBe("new");
  });

  it("takes keys out along with the channels' links to them", () => {
    const bare = withoutKeys(
      codeplug({
        keys: [{ name: "K" }] as never,
        channels: [
          { name: "D", mode: "dmr", key: "K" },
          { name: "F", mode: "fm" },
        ] as never,
      }),
    );
    expect(JSON.stringify(bare)).not.toContain("K");
    expect(bare.channels).toHaveLength(2);
  });
});

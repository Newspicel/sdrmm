import { describe, expect, it } from "vitest";
import { codeplug, fakeCompute, memoryTables } from "../test/programmer";
import { codeplugFile, libraryFile, openFile } from "./files";
import { Library } from "./library";

async function filled() {
  const tables = memoryTables();
  const library = new Library(tables, fakeCompute);
  const user = await library.addUser({ name: "Ann", dmr_id: 1 });
  const device = await library.addDevice({ name: "Radio", model_id: "rt4d", owner_id: user });
  const id = await library.addCodeplug(
    {
      name: "Club / 2026",
      model_id: "rt4d",
      device_id: device,
      user_id: user,
      codeplug: codeplug({ keys: [{ name: "secret" }] as never }),
    },
    Uint8Array.of(0, 128, 255),
  );
  await library.addGroup({ name: "Crew", codeplug_id: id, device_ids: [device] });
  return { tables, library, id };
}

describe("codeplug files", () => {
  it("brings a codeplug and its radio image back beside the old one", async () => {
    const { tables, library, id } = await filled();
    const { name, text } = await codeplugFile(tables, id, true);
    expect(name).toBe("Club-2026.json");
    const added = (await openFile(tables, fakeCompute, text)) ?? 0;
    expect(added).not.toBe(id);
    expect((await library.codeplug(added)).name).toBe("Club / 2026");
    expect(await library.image(added)).toEqual(Uint8Array.of(0, 128, 255));
    expect((await library.view()).codeplugs).toHaveLength(2);
  });

  it("leaves the image out with the keys, since it holds them too", async () => {
    const { tables, id } = await filled();
    const { text } = await codeplugFile(tables, id, false);
    expect(text).not.toContain("secret");
    expect(JSON.parse(text).codeplugs[0]).not.toHaveProperty("image");
  });

  it("carries a whole library, its links intact, into a full or an empty browser", async () => {
    const { tables, library } = await filled();
    const { text } = await libraryFile(tables);
    await openFile(tables, fakeCompute, text);
    const both = await library.view();
    expect(both.users.map((user) => user.name)).toEqual(["Ann", "Ann 2"]);
    expect(both.groups.map((group) => group.name)).toEqual(["Crew", "Crew 2"]);

    const fresh = memoryTables();
    await openFile(fresh, fakeCompute, text);
    const { users, devices, codeplugs, groups } = await new Library(fresh, fakeCompute).view();
    expect(devices[0]?.owner_id).toBe(users[0]?.id);
    expect(codeplugs[0]).toMatchObject({ user_id: users[0]?.id, device_id: devices[0]?.id });
    expect(groups[0]).toMatchObject({
      codeplug_id: codeplugs[0]?.id,
      radios: [{ device_id: devices[0]?.id }],
    });
  });

  it("refuses a damaged file whole", async () => {
    const { tables } = await filled();
    const good = JSON.parse((await libraryFile(tables)).text);
    const bad = [
      "{",
      "[]",
      JSON.stringify({ ...good, version: 2 }),
      JSON.stringify({ ...good, groups: [{ id: 1, name: "G" }] }),
      JSON.stringify({ ...good, devices: [{ id: 1, name: "D", model_id: "nothing" }] }),
      JSON.stringify({ ...good, codeplugs: [{ ...good.codeplugs[0], codeplug: { version: 9 } }] }),
    ];
    const fresh = memoryTables();
    for (const text of bad) {
      await expect(openFile(fresh, fakeCompute, text)).rejects.toThrow();
    }
    expect(await fresh.all("users")).toEqual([]);
  });
});

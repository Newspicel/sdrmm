import { describe, expect, it, vi } from "vitest";
import { codeplug, fakeCompute, memoryTables } from "../test/programmer";
import { localFetch } from "./backend";
import { type Dial, Jobs } from "./jobs";
import { Library } from "./library";

const ORIGIN = "http://localhost";

function setup() {
  const library = new Library(memoryTables(), fakeCompute);
  const dial = vi.fn() as unknown as Dial;
  const network = vi.fn(async () => new Response("outside"));
  const ports = { list: async () => [{ port: "1" }] };
  const jobs = new Jobs(library, dial);
  const local = localFetch({ compute: fakeCompute, library, jobs, ports }, network);
  const ask = async (method: string, path: string, body?: object) => {
    const response = await local(`${ORIGIN}/api/cps/${path}`, {
      method,
      body: body && JSON.stringify(body),
    });
    const text = await response.text();
    return { status: response.status, body: text === "" ? null : JSON.parse(text) };
  };
  return { ask, local, network };
}

describe("local API", () => {
  it("keeps a codeplug through its whole life", async () => {
    const { ask, network } = setup();
    const request = { name: "A", model_id: "rt4d", codeplug: codeplug() };
    const { id } = (await ask("POST", "codeplugs", request)).body;
    expect((await ask("GET", `codeplugs/${id}`)).body).toMatchObject({ id, name: "A" });
    await ask("PATCH", `codeplugs/${id}`, { ...request, name: "B" });
    expect((await ask("GET", "library")).body.codeplugs).toMatchObject([{ id, name: "B" }]);
    expect(await ask("DELETE", `codeplugs/${id}`)).toEqual({ status: 204, body: null });
    expect((await ask("GET", `codeplugs/${id}`)).status).toBe(404);
    expect(network).not.toHaveBeenCalled();
  });

  it("refuses as the server does", async () => {
    const { ask } = setup();
    await ask("POST", "users", { name: "Ann" });
    expect(await ask("POST", "users", { name: "Ann" })).toEqual({
      status: 409,
      body: { error: "that name is taken" },
    });
    expect((await ask("GET", "nowhere")).status).toBe(404);
  });

  it("lets every other request out", async () => {
    const { local, network } = setup();
    expect(await (await local(`${ORIGIN}/assets/a.wasm`)).text()).toBe("outside");
    expect(network).toHaveBeenCalledOnce();
  });
});

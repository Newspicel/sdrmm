import { describe, expect, it, vi } from "vitest";
import { codeplug, fakeCompute, memoryTables } from "../test/programmer";
import { type Dial, Jobs } from "./jobs";
import { Library } from "./library";
import { Cancelled, type Watcher } from "./transfer";

interface Dialled {
  call: { op: string; image?: Uint8Array };
  watcher: Watcher;
  finish: (body: object, image?: Uint8Array) => void;
  fail: (error: Error) => void;
  cancel: ReturnType<typeof vi.fn>;
}

async function setup() {
  const library = new Library(memoryTables(), fakeCompute);
  const dialled: Dialled[] = [];
  const dial = ((_port: string, call: Dialled["call"], watcher: Watcher) => {
    const cancel = vi.fn();
    let resolve: (result: object) => void = () => {};
    let reject: (error: Error) => void = () => {};
    const done = new Promise<object>((fulfil, refuse) => {
      resolve = fulfil;
      reject = refuse;
    });
    dialled.push({
      call,
      watcher,
      finish: (body, image) => resolve({ body, image }),
      fail: reject,
      cancel,
    });
    return { done, cancel };
  }) as unknown as Dial;
  const jobs = new Jobs(library, dial);
  const last = () => dialled.at(-1) as Dialled;
  const device = await library.addDevice({ name: "Radio", model_id: "rt4d" });
  const id = await library.addCodeplug(
    { name: "A", model_id: "rt4d", codeplug: codeplug() },
    Uint8Array.of(9),
  );
  const write = { model_id: "rt4d", port: "1", codeplug_id: id, device_id: device, confirm: true };
  return { library, jobs, last, write, id };
}

const ended = (jobs: Jobs) => vi.waitFor(() => expect(jobs.busy).toBe(false));

describe("radio transfers", () => {
  it("files what it read, image and all", async () => {
    const { library, jobs, last } = await setup();
    const job = jobs.read({ model_id: "rt4d", port: "1" });
    last().watcher.onNews({ kind: "progress", step: "reading", done: 5, total: 10 });
    expect(jobs.get(job.id)).toMatchObject({ state: "running", step: "reading", done_bytes: 5 });
    last().finish({ codeplug: codeplug() }, Uint8Array.of(4));
    await ended(jobs);
    const done = jobs.get(job.id);
    expect(done).toMatchObject({ state: "done", done_bytes: 10 });
    expect(await library.image(done.codeplug_id ?? 0)).toEqual(Uint8Array.of(4));
  });

  it("runs one transfer at a time", async () => {
    const { jobs, last } = await setup();
    jobs.read({ model_id: "rt4d", port: "1" });
    expect(() => jobs.read({ model_id: "rt4d", port: "2" })).toThrow("already running");
    last().fail(new Error("no answer"));
    await ended(jobs);
    expect(jobs.list()[0]).toMatchObject({ state: "failed", error: "no answer" });
    expect(() => jobs.read({ model_id: "rt4d", port: "2" })).not.toThrow();
  });

  it("writes only when confirmed, and restores the image only when asked", async () => {
    const { jobs, last, write } = await setup();
    await expect(jobs.write({ ...write, confirm: false })).rejects.toMatchObject({ status: 400 });
    await jobs.write(write);
    expect(last().call.image).toBeUndefined();
    last().fail(new Error("stop"));
    await ended(jobs);
    await jobs.write({ ...write, restore_image: true });
    expect(last().call.image).toEqual(Uint8Array.of(9));
  });

  it("forgets what a radio held before changing it, and notes it once written", async () => {
    const { library, jobs, last, write, id } = await setup();
    await library.addGroup({ name: "Crew", codeplug_id: id, device_ids: [write.device_id] });
    const state = async () => (await library.view()).groups[0]?.radios[0]?.state;
    await library.setWritten(write.device_id, { port: "1", codeplug: JSON.stringify(codeplug()) });

    await jobs.write(write);
    await last().watcher.onOverwriting();
    expect(await state()).toBe("new");
    last().fail(new Error("unplugged"));
    await ended(jobs);
    expect(await state()).toBe("new");

    await jobs.write(write);
    last().finish({ written: JSON.stringify(codeplug()) });
    await ended(jobs);
    expect(await state()).toBe("current");
  });

  it("cancels the running transfer only", async () => {
    const { jobs, last } = await setup();
    const { id } = jobs.read({ model_id: "rt4d", port: "1" });
    jobs.cancel(id);
    expect(last().cancel).toHaveBeenCalled();
    last().fail(new Cancelled("cancelled"));
    await ended(jobs);
    expect(jobs.get(id)).toMatchObject({ state: "cancelled" });
    expect(jobs.get(id).error).toBeUndefined();
    expect(() => jobs.cancel(id)).toThrow("already finished");
  });
});

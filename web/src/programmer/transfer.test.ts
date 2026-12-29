import { describe, expect, it, vi } from "vitest";
import { Cancelled, transfer } from "./transfer";
import type { Request, Start } from "./worker";

const NO_WATCH = { onNews: () => {}, onOverwriting: async () => {} };
const DONE: Request = {
  ask: "reply",
  reply: { outcome: "done", text: '{"model":"RT-4D"}', image: Uint8Array.of(1) },
};

function fakePort() {
  const log: string[] = [];
  let source: ReadableStreamDefaultController<Uint8Array> | null = null;
  const stream = () =>
    new ReadableStream<Uint8Array>({ start: (controller) => void (source = controller) });
  const port = {
    readable: null as ReadableStream<Uint8Array> | null,
    writable: null as WritableStream<Uint8Array> | null,
    open: async ({ baudRate }: { baudRate: number }) => {
      log.push(`open ${baudRate}`);
      port.readable = stream();
      port.writable = new WritableStream<Uint8Array>({
        write: (data) => void log.push(`send ${data.join()}`),
      });
    },
    close: async () => {
      log.push("close");
      port.readable = null;
      port.writable = null;
    },
    setSignals: async ({ dataTerminalReady }: { dataTerminalReady: boolean }) => {
      log.push(`lines ${dataTerminalReady}`);
    },
  };
  const garble = () => {
    port.readable = stream();
    return source;
  };
  return { log, port: port as unknown as SerialPort, source: () => source, garble };
}

/** A worker that plays `script`, each request sent once the page settled the last. */
function start(script: Request[], find: () => Promise<SerialPort>, watcher = NO_WATCH) {
  const terminate = vi.fn();
  const answers: number[] = [];
  const worker = {
    terminate,
    onmessage: null as ((event: { data: Request }) => Promise<void>) | null,
    postMessage: async ({ memory }: Start) => {
      const header = new Int32Array(memory, 0, 6);
      for (const data of script) {
        await worker.onmessage?.({ data });
        answers.push(Atomics.load(header, 2));
      }
    },
  };
  const running = transfer(
    { module: {} as WebAssembly.Module, startWorker: () => worker as unknown as Worker },
    find,
    { op: "identify", model_id: "rt4d" },
    watcher,
  );
  return { ...running, terminate, answers };
}

describe("transfer", () => {
  it("reopens the port for another rate with its lines as they were", async () => {
    const { log, port } = fakePort();
    const { done, terminate } = start(
      [
        { ask: "open", baud: 115_200 },
        { ask: "lines", asserted: true },
        { ask: "open", baud: 256_000 },
        { ask: "send", data: Uint8Array.of(1, 2) },
        DONE,
      ],
      async () => port,
    );
    expect((await done).body).toEqual({ model: "RT-4D" });
    expect(log).toEqual([
      "open 115200",
      "lines true",
      "close",
      "open 256000",
      "lines true",
      "send 1,2",
      "close",
    ]);
    expect(terminate).toHaveBeenCalled();
  });

  it("answers a port that does not open instead of hanging", async () => {
    const failed: Request = {
      ask: "reply",
      reply: { outcome: "failed", text: "no port", image: new Uint8Array() },
    };
    const { done, answers } = start([{ ask: "open", baud: 1 }, failed], () =>
      Promise.reject(new Error("no port")),
    );
    await expect(done).rejects.toThrow("no port");
    expect(answers[0]).toBe(2);
  });

  it("stops the write when its record cannot be cleared", async () => {
    const watcher = { ...NO_WATCH, onOverwriting: () => Promise.reject(new Error("full")) };
    const { done, answers } = start(
      [{ ask: "overwriting" }, DONE],
      async () => fakePort().port,
      watcher,
    );
    await done;
    expect(answers[0]).toBe(2);
  });

  it("tells a cancel from a fault", async () => {
    const reply: Request = {
      ask: "reply",
      reply: { outcome: "cancelled", text: "", image: new Uint8Array() },
    };
    await expect(start([reply], async () => fakePort().port).done).rejects.toBeInstanceOf(
      Cancelled,
    );
  });

  it("reads on after a garbled byte", async () => {
    const { port, source, garble } = fakePort();
    let memory: SharedArrayBuffer | undefined;
    let finish = () => {};
    const worker = {
      terminate: () => {},
      onmessage: null as ((event: { data: Request }) => Promise<void>) | null,
      postMessage: async (sent: Start) => {
        memory = sent.memory;
        await worker.onmessage?.({ data: { ask: "open", baud: 1 } });
        finish = () => void worker.onmessage?.({ data: DONE });
        const first = source();
        garble();
        first?.error(new DOMException("framing", "FramingError"));
      },
    };
    const { done } = transfer(
      { module: {} as WebAssembly.Module, startWorker: () => worker as unknown as Worker },
      async () => port,
      { op: "identify", model_id: "rt4d" },
      NO_WATCH,
    );
    const written = () => Atomics.load(new Int32Array(memory as SharedArrayBuffer, 0, 6), 0);
    await vi.waitFor(() => expect(port.readable?.locked).toBe(true));
    source()?.enqueue(Uint8Array.of(5));
    await vi.waitFor(() => expect(written()).toBe(1));
    finish();
    await done;
  });
});

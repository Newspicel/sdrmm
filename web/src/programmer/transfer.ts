import type { Input, News, Output, RadioOp } from "./engine";
import { LINK_BYTES, LinkFeed } from "./link";
import type { Request, Start } from "./worker";

const BUFFER_BYTES = 16_384;

export class Cancelled extends Error {}

/** An open port, its incoming bytes flowing to the worker. */
class OpenPort {
  readonly #port: SerialPort;
  #reader: ReadableStreamDefaultReader<Uint8Array> | null = null;
  #closing = false;
  readonly #writer: WritableStreamDefaultWriter<Uint8Array>;
  readonly #pump: Promise<void>;

  constructor(port: SerialPort, feed: LinkFeed) {
    if (port.readable === null || port.writable === null) {
      throw new Error("the port did not open");
    }
    this.#port = port;
    this.#writer = port.writable.getWriter();
    feed.opened();
    this.#pump = this.#run(feed);
  }

  /** A garbled byte ends the stream but not the port, which then offers a new one. */
  async #run(feed: LinkFeed): Promise<void> {
    while (!this.#closing && this.#port.readable !== null) {
      const reader = this.#port.readable.getReader();
      this.#reader = reader;
      await drain(reader, feed).catch((error) => console.warn("serial port", error));
      reader.releaseLock();
    }
    feed.gone();
  }

  send(data: Uint8Array): Promise<void> {
    return this.#writer.write(data);
  }

  lines(asserted: boolean): Promise<void> {
    return this.#port.setSignals({ dataTerminalReady: asserted, requestToSend: asserted });
  }

  async close(): Promise<void> {
    this.#closing = true;
    await this.#reader?.cancel().catch(() => {});
    await this.#pump;
    await this.#writer.ready.catch(() => {});
    this.#writer.releaseLock();
    await this.#port.close();
  }
}

async function drain(
  reader: ReadableStreamDefaultReader<Uint8Array>,
  feed: LinkFeed,
): Promise<void> {
  for (;;) {
    const { value, done } = await reader.read();
    if (done) {
      return;
    }
    feed.push(value);
  }
}

/** The page's hands on the port while the worker drives. */
class Hands {
  readonly #feed: LinkFeed;
  readonly #find: () => Promise<SerialPort>;
  #open: OpenPort | null = null;
  #asserted: boolean | null = null;

  constructor(feed: LinkFeed, find: () => Promise<SerialPort>) {
    this.#feed = feed;
    this.#find = find;
  }

  async carryOut(
    request: Exclude<Request, { ask: "news" | "reply" | "overwriting" }>,
  ): Promise<void> {
    switch (request.ask) {
      case "open": {
        await this.#release();
        const port = await this.#find();
        await port.open({ baudRate: request.baud, bufferSize: BUFFER_BYTES });
        this.#open = new OpenPort(port, this.#feed);
        if (this.#asserted !== null) {
          await this.#open.lines(this.#asserted);
        }
        return;
      }
      case "close":
        this.#asserted = null;
        return this.#release();
      case "send":
        return this.#held().send(request.data);
      case "lines":
        this.#asserted = request.asserted;
        return this.#held().lines(request.asserted);
    }
  }

  #held(): OpenPort {
    if (this.#open === null) {
      throw new Error("the port is closed");
    }
    return this.#open;
  }

  /** A radio that left its port cannot be closed cleanly, and need not be. */
  async #release(): Promise<void> {
    const open = this.#open;
    this.#open = null;
    await open?.close().catch((error) => console.warn("close serial port", error));
  }

  done(): Promise<void> {
    return this.#release();
  }
}

export interface Transfer<Op extends RadioOp> {
  done: Promise<{ body: Output<Op>; image: Uint8Array<ArrayBuffer> }>;
  cancel: () => void;
}

export interface Watcher {
  onNews: (news: News) => void;
  /** Settles before the first byte of the radio is changed; a failure stops the write. */
  onOverwriting: () => Promise<void>;
}

export type StartWorker = () => Worker;

export function transfer<Op extends RadioOp>(
  { module, startWorker }: { module: WebAssembly.Module; startWorker: StartWorker },
  find: () => Promise<SerialPort>,
  { op, image, ...input }: { op: Op; image?: Uint8Array } & Input<Op>,
  { onNews, onOverwriting }: Watcher,
): Transfer<Op> {
  const memory = new SharedArrayBuffer(LINK_BYTES);
  const feed = new LinkFeed(memory);
  const hands = new Hands(feed, find);
  const worker = startWorker();
  const done = new Promise<{ body: Output<Op>; image: Uint8Array<ArrayBuffer> }>(
    (resolve, reject) => {
      worker.onerror = (event) => reject(new Error(event.message || "the programmer crashed"));
      worker.onmessage = async ({ data }: MessageEvent<Request>) => {
        if (data.ask === "news") {
          onNews(data.news);
          return;
        }
        if (data.ask === "reply") {
          const { outcome, text } = data.reply;
          if (outcome === "done") {
            resolve({ body: JSON.parse(text), image: data.reply.image });
          } else {
            reject(outcome === "cancelled" ? new Cancelled(text) : new Error(text));
          }
          return;
        }
        try {
          await (data.ask === "overwriting" ? onOverwriting() : hands.carryOut(data));
          feed.settle();
        } catch (error) {
          feed.settle(error instanceof Error ? error.message : String(error));
        }
      };
    },
  ).finally(async () => {
    worker.terminate();
    await hands.done();
  });
  const start: Start = { module, memory, call: { op, ...input }, image };
  worker.postMessage(start, { transfer: [] });
  return { done, cancel: () => feed.cancel() };
}

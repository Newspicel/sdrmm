/** Memory the page and the worker share: the page feeds serial bytes in, the worker waits on them. */
const HEADER = 6;
const TROUBLE_BYTES = 512;
const RING_BYTES = 1 << 16;
const RING_AT = HEADER * 4 + TROUBLE_BYTES;

const WRITTEN = 0;
const READ = 1;
const REPLY = 2;
const GONE = 3;
const CANCEL = 4;
const NEVER = 5;

const PENDING = 0;
const OK = 1;
const FAILED = 2;

export const LINK_BYTES = RING_AT + RING_BYTES;

function views(memory: SharedArrayBuffer) {
  return {
    header: new Int32Array(memory, 0, HEADER),
    trouble: new Uint8Array(memory, HEADER * 4, TROUBLE_BYTES),
    ring: new Uint8Array(memory, RING_AT, RING_BYTES),
  };
}

function writeText(into: Uint8Array, text: string): void {
  into.fill(0);
  into.set(new TextEncoder().encode(text).subarray(0, into.length));
}

/** The page's end. */
export class LinkFeed {
  readonly #view: ReturnType<typeof views>;

  constructor(memory: SharedArrayBuffer) {
    this.#view = views(memory);
  }

  opened(): void {
    Atomics.store(this.#view.header, GONE, 0);
  }

  /** Takes what fits; the protocols notice missing bytes and ask again. */
  push(bytes: Uint8Array): void {
    const { header, ring } = this.#view;
    const start = Atomics.load(header, WRITTEN);
    const room = RING_BYTES - ((start - Atomics.load(header, READ)) | 0);
    const taken = bytes.subarray(0, room);
    for (const [index, byte] of taken.entries()) {
      ring[(start + index) & (RING_BYTES - 1)] = byte;
    }
    Atomics.store(header, WRITTEN, (start + taken.length) | 0);
    Atomics.notify(header, WRITTEN);
  }

  gone(): void {
    Atomics.store(this.#view.header, GONE, 1);
    Atomics.notify(this.#view.header, WRITTEN);
  }

  /** Answers what the worker asked for: done, or why not. */
  settle(error?: string): void {
    const { header, trouble } = this.#view;
    if (error !== undefined) {
      writeText(trouble, error);
    }
    Atomics.store(header, REPLY, error === undefined ? OK : FAILED);
    Atomics.notify(header, REPLY);
  }

  cancel(): void {
    Atomics.store(this.#view.header, CANCEL, 1);
  }
}

const RECHECK_MS = 100;

/** The worker's end, which blocks. */
export class LinkTap {
  readonly #view: ReturnType<typeof views>;

  constructor(memory: SharedArrayBuffer) {
    this.#view = views(memory);
  }

  /** Runs `ask`, then waits for the page to settle it. */
  ask(ask: () => void): boolean {
    const { header } = this.#view;
    Atomics.store(header, REPLY, PENDING);
    ask();
    while (Atomics.load(header, REPLY) === PENDING) {
      Atomics.wait(header, REPLY, PENDING);
    }
    return Atomics.load(header, REPLY) === OK;
  }

  /** Fills `buffer` and says how far it got, or null when the port is gone. */
  receive(buffer: Uint8Array, timeoutMs: number): number | null {
    const { header } = this.#view;
    const deadline = performance.now() + timeoutMs;
    let filled = 0;
    while (filled < buffer.length) {
      const written = Atomics.load(header, WRITTEN);
      filled += this.#take(buffer.subarray(filled), written);
      if (filled === buffer.length) {
        break;
      }
      if (Atomics.load(header, GONE) === 1) {
        this.#say("the radio left its port");
        return null;
      }
      const left = deadline - performance.now();
      if (left <= 0) {
        break;
      }
      Atomics.wait(header, WRITTEN, written, Math.min(left, RECHECK_MS));
    }
    return filled;
  }

  #take(buffer: Uint8Array, written: number): number {
    const { header, ring } = this.#view;
    const start = Atomics.load(header, READ);
    const count = Math.min(buffer.length, (written - start) | 0);
    for (let index = 0; index < count; index += 1) {
      buffer[index] = ring[(start + index) & (RING_BYTES - 1)] ?? 0;
    }
    Atomics.store(header, READ, (start + count) | 0);
    return count;
  }

  discard(): void {
    const { header } = this.#view;
    Atomics.store(header, READ, Atomics.load(header, WRITTEN));
  }

  #say(text: string): void {
    writeText(this.#view.trouble, text);
  }

  trouble(): Uint8Array {
    const { trouble } = this.#view;
    const end = trouble.indexOf(0);
    return trouble.slice(0, end < 0 ? trouble.length : end);
  }

  cancelled(): boolean {
    return Atomics.load(this.#view.header, CANCEL) === 1;
  }

  pause(ms: number): void {
    Atomics.wait(this.#view.header, NEVER, 0, ms);
  }
}

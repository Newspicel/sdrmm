import type {
  Codeplug,
  CodeplugCounts,
  ConversionReport,
  CpsConvertResponse,
  CpsPortsResponse,
  CpsUser,
  GroupRadioState,
  MergeMode,
  MergePart,
  RadioIdent,
  RadioModelsResponse,
} from "../lib/types";

export interface Crew {
  shared: Codeplug | null;
  radios: {
    device_id: number;
    model_id: string;
    owner: CpsUser | null;
    written: string | null;
  }[];
}

/** What `sdrmm-cps-web` takes as `Call`, and what each call answers. */
interface Calls {
  models: [object, RadioModelsResponse];
  ports: [{ ports: { port: string; vid?: number; pid?: number }[] }, CpsPortsResponse];
  check: [{ model_id: string; codeplug: Codeplug }, CodeplugCounts];
  convert: [
    { codeplug: Codeplug; target_model_id: string; user: CpsUser | null },
    CpsConvertResponse,
  ];
  merge: [
    {
      model_id: string;
      codeplug: Codeplug;
      source_model_id: string;
      source: Codeplug;
      mode?: MergeMode;
      parts?: MergePart[];
    },
    CpsConvertResponse,
  ];
  states: [{ crew: Crew }, GroupRadioState[]];
  share: [{ crew: Crew; device_id: number }, { codeplug: Codeplug; report: ConversionReport }];
  identify: [{ model_id: string }, RadioIdent];
  read: [{ model_id: string }, { codeplug: Codeplug }];
  write: [
    {
      model_id: string;
      codeplug: Codeplug;
      user: CpsUser | null;
      fitted: ConversionReport | null;
    },
    { written: string },
  ];
}

export type RadioOp = "identify" | "read" | "write";
export type PageOp = Exclude<keyof Calls, RadioOp>;
export type Input<Op extends keyof Calls> = Calls[Op][0];
export type Output<Op extends keyof Calls> = Calls[Op][1];

export type News =
  | { kind: "progress"; step: string; done: number; total: number }
  | { kind: "waiting" }
  | { kind: "met"; ident: RadioIdent }
  | { kind: "fitted"; report: ConversionReport };

export interface Reply {
  outcome: "failed" | "done" | "cancelled";
  text: string;
  image: Uint8Array<ArrayBuffer>;
}

const OUTCOMES = ["failed", "done", "cancelled"] as const;

/** The serial side of the module; a page that only computes leaves it out. */
export interface Radio {
  open(baud: number): boolean;
  close(): void;
  send(data: Uint8Array): boolean;
  /** Bytes received, or null when the port is gone. */
  receive(buffer: Uint8Array, timeoutMs: number): number | null;
  discard(): void;
  lines(asserted: boolean): boolean;
  trouble(): Uint8Array;
  pause(ms: number): void;
  cancelled(): boolean;
  /** Called before the radio is changed; false stops the write. */
  overwriting(): boolean;
  tell(news: News): void;
}

interface Exports {
  memory: WebAssembly.Memory;
  alloc(len: number): number;
  call(json: number, len: number, image: number, imageLen: number): void;
}

const NO_RADIO = new TextEncoder().encode("this page has no radio");

const NONE: Radio = {
  open: () => false,
  close: () => {},
  send: () => false,
  receive: () => null,
  discard: () => {},
  lines: () => false,
  trouble: () => NO_RADIO,
  pause: () => {},
  cancelled: () => false,
  overwriting: () => false,
  tell: () => {},
};

const done = (ok: boolean) => (ok ? 0 : -1);

export type Run = (call: object, image?: Uint8Array) => Reply;

export async function instantiate(module: WebAssembly.Module, radio: Radio = NONE): Promise<Run> {
  let reply: Reply | null = null;
  const bytes = (at: number, len: number) => new Uint8Array(exports.memory.buffer, at, len);
  const text = (at: number, len: number) => new TextDecoder().decode(bytes(at, len));
  const page = {
    open: (baud: number) => done(radio.open(baud)),
    close: () => radio.close(),
    send: (at: number, len: number) => done(radio.send(bytes(at, len).slice())),
    receive: (at: number, len: number, ms: number) => radio.receive(bytes(at, len), ms) ?? -1,
    discard: () => radio.discard(),
    lines: (asserted: number) => done(radio.lines(asserted !== 0)),
    trouble: (at: number, len: number) => {
      const trouble = radio.trouble().subarray(0, len);
      bytes(at, len).set(trouble);
      return trouble.length;
    },
    pause: (ms: number) => radio.pause(ms),
    cancelled: () => Number(radio.cancelled()),
    overwriting: () => done(radio.overwriting()),
    tell: (at: number, len: number) => radio.tell(JSON.parse(text(at, len)) as News),
    reply: (outcome: number, at: number, len: number, image: number, imageLen: number) => {
      reply = {
        outcome: OUTCOMES[outcome] ?? "failed",
        text: text(at, len),
        image: bytes(image, imageLen).slice(),
      };
    },
  };
  const instance = await WebAssembly.instantiate(module, { page });
  const exports = instance.exports as unknown as Exports;
  const place = (data: Uint8Array) => {
    const at = exports.alloc(data.length);
    bytes(at, data.length).set(data);
    return at;
  };
  return (call, image = new Uint8Array()) => {
    reply = null;
    const json = new TextEncoder().encode(JSON.stringify(call));
    try {
      exports.call(place(json), json.length, place(image), image.length);
    } catch (error) {
      reply ??= { outcome: "failed", text: String(error), image: new Uint8Array() };
    }
    return reply ?? { outcome: "failed", text: "no answer", image: new Uint8Array() };
  };
}

export type Compute = <Op extends PageOp>(op: Op, input: Input<Op>) => Output<Op>;

/** Calls that need no radio, answered on the spot. */
export async function compute(module: WebAssembly.Module): Promise<Compute> {
  const run = await instantiate(module);
  return (op, input) => {
    const reply = run({ op, ...input });
    if (reply.outcome !== "done") {
      throw new Error(reply.text);
    }
    return JSON.parse(reply.text);
  };
}

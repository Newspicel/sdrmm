import type {
  Codeplug,
  ConversionReport,
  CpsGroupWriteRequest,
  CpsJob,
  CpsReadRequest,
  CpsUser,
  CpsWriteRequest,
  RadioIdent,
} from "../lib/types";
import type { Input, News, RadioOp } from "./engine";
import { type Library, Refused } from "./library";
import { Cancelled, type Transfer, type Watcher } from "./transfer";

/** Starts a call on the radio behind the port of that name. */
export type Dial = <Op extends RadioOp>(
  port: string,
  call: { op: Op; image?: Uint8Array } & Input<Op>,
  watcher: Watcher,
) => Transfer<Op>;

const HISTORY = 32;

interface Order {
  model_id: string;
  port: string;
  codeplug_id: number;
  device_id: number | null | undefined;
  codeplug: Codeplug;
  user: CpsUser | null;
  fitted: ConversionReport | null;
  image: Uint8Array | undefined;
}

/** The radio transfers this page ran, one at a time. */
export class Jobs {
  readonly #library: Library;
  readonly #dial: Dial;
  #jobs: CpsJob[] = [];
  #running: { id: number; cancel: () => void } | null = null;
  #busy = false;
  #next = 1;

  constructor(library: Library, dial: Dial) {
    this.#library = library;
    this.#dial = dial;
  }

  get busy(): boolean {
    return this.#busy;
  }

  list(): CpsJob[] {
    return this.#jobs.map((job) => ({ ...job }));
  }

  get(id: number): CpsJob {
    const job = this.#jobs.find((entry) => entry.id === id);
    if (job === undefined) {
      throw new Refused(404, `job ${id} not found`);
    }
    return { ...job };
  }

  cancel(id: number): CpsJob {
    const job = this.get(id);
    if (this.#running?.id !== id) {
      throw new Refused(409, `job ${id} has already finished`);
    }
    this.#running.cancel();
    return job;
  }

  #hold(): void {
    if (this.#busy) {
      throw new Refused(409, "another radio transfer is already running");
    }
    this.#busy = true;
  }

  async identify(model_id: string, port: string): Promise<RadioIdent> {
    this.#hold();
    try {
      const watcher = { onNews: () => {}, onOverwriting: async () => {} };
      return (await this.#dial(port, { op: "identify", model_id }, watcher).done).body;
    } finally {
      this.#busy = false;
    }
  }

  read({ model_id, port, name, device_id, user_id }: CpsReadRequest): CpsJob {
    const job = this.#start("read", { model_id, port, device_id });
    return this.#run(job, { op: "read", model_id }, async ({ body: { codeplug }, image }) => {
      job.codeplug_id = await this.#library.addCodeplug(
        { name: name ?? `Read from ${model_id}`, model_id, device_id, user_id, codeplug },
        image,
      );
    });
  }

  async write(request: CpsWriteRequest): Promise<CpsJob> {
    confirmed(request.confirm);
    const { model_id, port, codeplug_id, device_id, user_id } = request;
    const { codeplug } = await this.#library.codeplug(codeplug_id);
    const user = user_id == null ? null : await this.#library.user(user_id);
    const image = request.restore_image ? await this.#library.image(codeplug_id) : undefined;
    if (request.restore_image && image === undefined) {
      throw new Refused(400, `codeplug ${codeplug_id} holds no radio image`);
    }
    const fitted = null;
    return this.#write({ model_id, port, codeplug_id, device_id, codeplug, user, fitted, image });
  }

  async writeGroupRadio(id: number, request: CpsGroupWriteRequest): Promise<CpsJob> {
    confirmed(request.confirm);
    const { device_id, port } = request;
    const { model_id, codeplug_id, codeplug, report } = await this.#library.share(id, device_id);
    return this.#write({
      model_id,
      port,
      codeplug_id,
      device_id,
      codeplug,
      user: null,
      fitted: report,
      image: undefined,
    });
  }

  #write({ codeplug, user, fitted, image, ...about }: Order): CpsJob {
    const { model_id, device_id, port } = about;
    const job = this.#start("write", about);
    const onOverwriting = async () => {
      if (device_id != null) {
        await this.#library.setWritten(device_id, null);
      }
    };
    return this.#run(
      job,
      { op: "write", model_id, codeplug, user, fitted, image },
      async ({ body: { written } }) => {
        if (device_id != null) {
          await this.#library.setWritten(device_id, { port, codeplug: written });
        }
      },
      onOverwriting,
    );
  }

  #start(
    kind: CpsJob["kind"],
    about: Pick<CpsJob, "model_id" | "port" | "device_id" | "codeplug_id">,
  ): CpsJob {
    this.#hold();
    const job: CpsJob = {
      ...about,
      id: this.#next,
      kind,
      state: "running",
      step: "opening",
      done_bytes: 0,
      total_bytes: 0,
      started_at: new Date().toISOString(),
    };
    this.#next += 1;
    this.#jobs = [...this.#jobs, job].slice(-HISTORY);
    return job;
  }

  #run<Op extends RadioOp>(
    job: CpsJob,
    call: { op: Op; image?: Uint8Array } & Input<Op>,
    land: (result: Awaited<Transfer<Op>["done"]>) => Promise<void>,
    onOverwriting: () => Promise<void> = async () => {},
  ): CpsJob {
    const { done, cancel } = this.#dial(job.port, call, {
      onNews: (news) => follow(job, news),
      onOverwriting,
    });
    this.#running = { id: job.id, cancel };
    void done
      .then(land)
      .then(
        () => {
          job.state = "done";
          job.step = "done";
          job.done_bytes = job.total_bytes;
        },
        (error: unknown) => {
          const stopped = error instanceof Cancelled;
          job.state = stopped ? "cancelled" : "failed";
          job.step = job.state;
          if (!stopped) {
            job.error = error instanceof Error ? error.message : String(error);
          }
        },
      )
      .finally(() => {
        job.finished_at = new Date().toISOString();
        this.#running = null;
        this.#busy = false;
      });
    return { ...job };
  }
}

function confirmed(confirm: boolean): void {
  if (!confirm) {
    throw new Refused(400, "a write needs `confirm` set, because it replaces what the radio holds");
  }
}

function follow(job: CpsJob, news: News): void {
  switch (news.kind) {
    case "progress":
      job.step = news.step;
      job.done_bytes = news.done;
      job.total_bytes = news.total;
      return;
    case "waiting":
      job.step = "waiting for the radio";
      return;
    case "met":
      job.radio = news.ident;
      return;
    case "fitted":
      job.report = news.report;
      return;
  }
}

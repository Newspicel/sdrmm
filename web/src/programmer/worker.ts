import { instantiate, type News, type Reply } from "./engine";
import { LinkTap } from "./link";

export interface Start {
  module: WebAssembly.Module;
  memory: SharedArrayBuffer;
  call: object;
  image: Uint8Array | undefined;
}

/** What the worker asks of the page. The page settles all but `news` and `reply`. */
export type Request =
  | { ask: "open"; baud: number }
  | { ask: "close" }
  | { ask: "send"; data: Uint8Array<ArrayBuffer> }
  | { ask: "lines"; asserted: boolean }
  | { ask: "overwriting" }
  | { ask: "news"; news: News }
  | { ask: "reply"; reply: Reply };

const post = (request: Request) => self.postMessage(request, { transfer: [] });

self.onmessage = async ({ data }: MessageEvent<Start>) => {
  const link = new LinkTap(data.memory);
  const run = await instantiate(data.module, {
    open: (baud) => link.ask(() => post({ ask: "open", baud })),
    close: () => {
      link.ask(() => post({ ask: "close" }));
    },
    send: (bytes) => link.ask(() => post({ ask: "send", data: bytes.slice() })),
    receive: (buffer, timeoutMs) => link.receive(buffer, timeoutMs),
    discard: () => link.discard(),
    lines: (asserted) => link.ask(() => post({ ask: "lines", asserted })),
    trouble: () => link.trouble(),
    pause: (ms) => link.pause(ms),
    cancelled: () => link.cancelled(),
    overwriting: () => link.ask(() => post({ ask: "overwriting" })),
    tell: (news) => post({ ask: "news", news }),
  });
  post({ ask: "reply", reply: run(data.call, data.image) });
};

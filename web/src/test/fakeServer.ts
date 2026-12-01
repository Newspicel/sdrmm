import { vi } from "vitest";

/** A reply body sent as JSON, or a whole `Response` for a status or body of its own. */
export type Handler = (request: Request) => unknown;

/**
 * The HTTP API in memory: `fetch` answers from routes keyed "METHOD /path" and logs each request.
 * Each answer comes on a later task, as off a real network, so a loop of requests cannot starve
 * the event loop inside one `act`.
 */
export interface FakeServer {
  route: (key: string, handler: Handler) => void;
  /** The requests made to `key` so far, oldest first, bodies still unread. */
  requests: (key: string) => Request[];
  calls: (key: string) => number;
}

export function fakeServer(routes: Record<string, Handler>): FakeServer {
  const table = new Map(Object.entries(routes));
  const log: { key: string; request: Request }[] = [];
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = new Request(input, init);
    const key = `${request.method} ${new URL(request.url).pathname}`;
    log.push({ key, request: request.clone() });
    await new Promise((resolve) => setTimeout(resolve, 0));
    const handler = table.get(key);
    if (handler === undefined) {
      return Response.json({ error: "no_route", detail: key }, { status: 501 });
    }
    const reply = await handler(request);
    return reply instanceof Response ? reply : Response.json(reply);
  });
  const requests = (key: string) =>
    log.filter((entry) => entry.key === key).map((entry) => entry.request);
  return {
    route: (key, handler) => {
      table.set(key, handler);
    },
    requests,
    calls: (key) => requests(key).length,
  };
}

export interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
}

/** A reply a test holds back until it chooses to let it through. */
export function deferred<T>(): Deferred<T> {
  const held: { settle?: (value: T) => void } = {};
  const promise = new Promise<T>((settle) => {
    held.settle = settle;
  });
  return { promise, resolve: (value) => held.settle?.(value) };
}

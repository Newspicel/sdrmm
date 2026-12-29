import type { ApiError } from "../lib/types";
import type { Compute } from "./engine";
import type { Jobs } from "./jobs";
import { type Library, Refused } from "./library";
import type { Ports } from "./ports";

export interface Parts {
  compute: Compute;
  library: Library;
  jobs: Jobs;
  ports: Pick<Ports, "list">;
}

type Route = (parts: Parts, id: number, body: never) => unknown;

/** The `/api/cps` routes of the server, answered in this page. */
const ROUTES: Record<string, Route> = {
  "GET models": ({ compute }) => compute("models", {}),
  "GET ports": async ({ compute, ports }) => compute("ports", { ports: await ports.list() }),
  "GET library": ({ library }) => library.view(),
  "GET jobs": ({ jobs }) => ({ jobs: jobs.list() }),
  "GET jobs/#": ({ jobs }, id) => jobs.get(id),
  "DELETE jobs/#": ({ jobs }, id) => jobs.cancel(id),
  "POST identify": ({ jobs }, _, body: { model_id: string; port: string }) =>
    jobs.identify(body.model_id, body.port),
  "POST read": ({ jobs }, _, body) => jobs.read(body),
  "POST write": ({ jobs }, _, body) => jobs.write(body),
  "POST users": async ({ library }, _, body) => ({ id: await library.addUser(body) }),
  "PATCH users/#": ({ library }, id, body) => library.saveUser(id, body),
  "DELETE users/#": ({ library }, id) => library.removeUser(id),
  "POST devices": async ({ library }, _, body) => ({ id: await library.addDevice(body) }),
  "DELETE devices/#": ({ library }, id) => library.removeDevice(id),
  "POST codeplugs": async ({ library }, _, body) => ({ id: await library.addCodeplug(body) }),
  "GET codeplugs/#": ({ library }, id) => library.codeplug(id),
  "PATCH codeplugs/#": ({ library }, id, body) => library.saveCodeplug(id, body),
  "DELETE codeplugs/#": ({ library }, id) => library.removeCodeplug(id),
  "POST codeplugs/#/convert": ({ library }, id, body) => library.convert(id, body),
  "POST codeplugs/#/merge": ({ library }, id, body) => library.merge(id, body),
  "POST groups": async ({ library }, _, body) => ({ id: await library.addGroup(body) }),
  "PATCH groups/#": ({ library }, id, body) => library.saveGroup(id, body),
  "DELETE groups/#": ({ library }, id) => library.removeGroup(id),
  "POST groups/#/radios": async ({ library }, id, body) => ({
    id: await library.addGroupRadio(id, body),
  }),
  "POST groups/#/write": ({ jobs }, id, body) => jobs.writeGroupRadio(id, body),
};

const PREFIX = "/api/cps/";

function refusal(error: unknown): Response {
  const status = error instanceof Refused ? error.status : 400;
  const body: ApiError = { error: error instanceof Error ? error.message : String(error) };
  return Response.json(body, { status });
}

async function answer(parts: Parts, request: Request): Promise<Response> {
  const path = new URL(request.url).pathname.slice(PREFIX.length);
  const id = /\/(\d+)(?=\/|$)/.exec(path)?.[1];
  const key = `${request.method} ${path.replace(/\/\d+(?=\/|$)/, "/#")}`;
  const route = ROUTES[key];
  if (route === undefined) {
    return refusal(new Refused(404, `no route ${key}`));
  }
  try {
    const text = await request.text();
    const body = text === "" ? undefined : JSON.parse(text);
    const reply = await route(parts, Number(id ?? 0), body as never);
    return reply === undefined ? new Response(null, { status: 204 }) : Response.json(reply);
  } catch (error) {
    return refusal(error);
  }
}

/** A `fetch` that answers the programmer's API here and never sends it anywhere. */
export function localFetch(parts: Parts, network: typeof fetch): typeof fetch {
  return async (input, init) => {
    const request = new Request(input, init);
    return new URL(request.url).pathname.startsWith(PREFIX)
      ? answer(parts, request)
      : network(request);
  };
}

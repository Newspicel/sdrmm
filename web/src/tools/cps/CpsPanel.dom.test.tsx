import { describe, expect, it } from "vitest";
import type { CpsJob, CpsLibraryResponse } from "../../lib/types";
import { render, update, waitFor, withQueries } from "../../test/dom";
import { fakeServer } from "../../test/fakeServer";
import { CpsPanel } from "./CpsPanel";

const JOBS = "GET /api/cps/jobs";
const LIBRARY = "GET /api/cps/library";
const CODEPLUG = "GET /api/cps/codeplugs/7";

const EMPTY_LIBRARY: CpsLibraryResponse = { codeplugs: [], devices: [], users: [] };

function job(over: Partial<CpsJob>): CpsJob {
  return {
    id: 4,
    kind: "read",
    model_id: "anytone-d890uv",
    port: "/dev/cu.usb",
    state: "running",
    step: "channels",
    done_bytes: 50,
    total_bytes: 200,
    started_at: "2026-08-23T00:00:00Z",
    ...over,
  };
}

function server(jobs: () => CpsJob[]) {
  return fakeServer({
    "GET /api/cps/ports": () => ({ ports: [], ignored_ports: [] }),
    "GET /api/cps/models": () => ({ models: [] }),
    [LIBRARY]: () => EMPTY_LIBRARY,
    [JOBS]: () => ({ jobs: jobs() }),
  });
}

describe("CpsPanel transfer jobs", () => {
  it("refreshes the library and opens the codeplug when a read lands", async () => {
    const api = server(() =>
      api.calls(JOBS) <= 1 ? [job({})] : [job({ state: "done", codeplug_id: 7 })],
    );
    await render(withQueries(<CpsPanel />));
    await waitFor(() => expect(api.calls(LIBRARY)).toBe(1));
    expect(api.calls(CODEPLUG)).toBe(0);
    await waitFor(() => expect(api.calls(LIBRARY)).toBe(2));
    await waitFor(() => expect(api.calls(CODEPLUG)).toBe(1));
  });

  it("leaves the library alone for a job that finished before the panel opened", async () => {
    const api = server(() => [job({ state: "done", codeplug_id: 7 })]);
    const panel = await render(withQueries(<CpsPanel />));
    await waitFor(() => expect(panel.container.textContent).toContain("Reading finished"));
    await update(() => new Promise((resolve) => setTimeout(resolve, 100)));
    expect(api.calls(LIBRARY)).toBe(1);
    expect(api.calls(JOBS)).toBe(1);
    expect(api.calls(CODEPLUG)).toBe(0);
  });
});

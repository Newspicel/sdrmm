import { describe, expect, it } from "vitest";
import type {
  ConversionReport,
  CpsCodeplugInfo,
  CpsJob,
  CpsLibraryResponse,
} from "../../lib/types";
import { button, click, render, update, waitFor, withQueries } from "../../test/dom";
import { fakeServer } from "../../test/fakeServer";
import { CpsPanel } from "./CpsPanel";

const JOBS = "GET /api/cps/jobs";
const LIBRARY = "GET /api/cps/library";
const CODEPLUG = "GET /api/cps/codeplugs/7";

const EMPTY_LIBRARY: CpsLibraryResponse = { codeplugs: [], devices: [], groups: [], users: [] };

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

const COUNTS = { channels: 1, contacts: 0, group_lists: 0, radio_ids: 1, scan_lists: 0, zones: 0 };

function codeplugInfo(id: number, name: string): CpsCodeplugInfo {
  return {
    id,
    name,
    model_id: "anytone-d890uv",
    created_at: "2026-08-23T00:00:00Z",
    updated_at: "2026-08-23T00:00:00Z",
    counts: COUNTS,
  };
}

function report(message: string): ConversionReport {
  return {
    target_model: "anytone-d890uv",
    before: COUNTS,
    after: COUNTS,
    issues: [{ severity: "adjusted", scope: "channel", message }],
  };
}

function reportServer() {
  const jobs: CpsJob[] = [];
  const model = { id: "anytone-d890uv", manufacturer: "AnyTone", model: "AT-D890UV" };
  const port = {
    port: "/dev/cu.usb",
    label: "USB radio",
    match_kind: "confirmed",
    candidate_models: [model.id],
  };
  return fakeServer({
    "GET /api/cps/ports": () => ({ ports: [port], ignored_ports: [] }),
    "GET /api/cps/models": () => ({ models: [model] }),
    [LIBRARY]: () => ({
      codeplugs: [codeplugInfo(7, "Club net"), codeplugInfo(8, "Home net")],
      devices: [],
      groups: [],
      users: [],
    }),
    [JOBS]: () => ({ jobs }),
    "POST /api/cps/codeplugs/7/convert": () => ({ codeplug: {}, report: report("from the copy") }),
    "POST /api/cps/write": () => {
      const written = job({
        kind: "write",
        state: "done",
        codeplug_id: 7,
        report: report("from the write"),
      });
      jobs.push(written);
      return written;
    },
  });
}

async function pickPort(container: HTMLElement): Promise<void> {
  await click(container.querySelector<HTMLElement>('[aria-label="Serial port"]') as HTMLElement);
  await waitFor(() => expect(document.querySelectorAll('[role="option"]').length).toBe(2));
  await click(document.querySelectorAll<HTMLElement>('[role="option"]')[1] as HTMLElement);
}

function libraryEntry(container: HTMLElement, name: string): HTMLButtonElement {
  const found = [...container.querySelectorAll("button")].find((entry) =>
    entry.textContent?.startsWith(name),
  );
  if (found === undefined) {
    throw new Error(`no "${name}" entry`);
  }
  return found;
}

describe("CpsPanel library", () => {
  it("opens the first codeplug by itself and picks the one sure port", async () => {
    const api = reportServer();
    const { container } = await render(withQueries(<CpsPanel />));
    await waitFor(() => expect(api.calls(CODEPLUG)).toBeGreaterThan(0));
    await waitFor(() => expect(button(container, "Write to radio").disabled).toBe(false));
  });
});

describe("CpsPanel reports", () => {
  it("shows the write's report after a copy, and only on its codeplug", async () => {
    reportServer();
    const { container } = await render(withQueries(<CpsPanel />));
    await waitFor(() => expect(container.textContent).toContain("Club net"));
    await click(libraryEntry(container, "Club net"));
    await click(button(container, "Copy"));
    await click(button(document.body, "Copy for that radio"));
    await waitFor(() => expect(container.textContent).toContain("from the copy"));

    await click(libraryEntry(container, "Home net"));
    expect(container.textContent).not.toContain("from the copy");
    await click(libraryEntry(container, "Club net"));

    await pickPort(container);
    await click(button(container, "Write to radio"));
    await click(button(container, "Confirm write to radio"));
    await waitFor(() => expect(container.textContent).toContain("from the write"));
    expect(container.textContent).not.toContain("from the copy");

    await click(libraryEntry(container, "Home net"));
    expect(container.textContent).not.toContain("from the write");
  });
});

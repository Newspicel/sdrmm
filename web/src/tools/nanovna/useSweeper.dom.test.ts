import { describe, expect, it } from "vitest";
import type { NanoVnaSweepRequest } from "../../lib/types";
import { renderHook, update, waitFor } from "../../test/dom";
import { deferred, fakeServer } from "../../test/fakeServer";
import { resonantSweep } from "./testdata";
import { useSweeper } from "./useSweeper";

const RUN = "POST /api/tools/run";

const REQUEST: NanoVnaSweepRequest = {
  port: "/dev/cu.usbmodem4001",
  start_hz: 1_000_000,
  stop_hz: 30_000_000,
  points: 11,
  averages: 1,
};

const SWEEP = { tool: "nanovna", result: { kind: "sweep", ...resonantSweep(11) } };

interface Props {
  request: NanoVnaSweepRequest | null;
  enabled: boolean;
}

function sweeper(props: Props = { request: REQUEST, enabled: true }) {
  return renderHook(({ request, enabled }: Props) => useSweeper(request, enabled), props);
}

async function startHz(request: Request | undefined): Promise<number> {
  const body = (await request?.json()) as { request: { start_hz: number } };
  return body.request.start_hz;
}

describe("useSweeper", () => {
  it("sweeps again each time the last sweep is back while live", async () => {
    const server = fakeServer({ [RUN]: () => SWEEP });
    const hook = await sweeper();
    await update(() => hook.current.setLive(true));
    await waitFor(() => expect(hook.current.count).toBeGreaterThanOrEqual(3));
    await update(() => hook.current.setLive(false));
    const sent = server.calls(RUN);
    await waitFor(() => expect(hook.current.busy).toBe(false));
    expect(server.calls(RUN)).toBeLessThanOrEqual(sent + 1);
    expect(hook.current.sweep?.points).toHaveLength(11);
  });

  it("turns live off and shows the error when a sweep fails", async () => {
    const server = fakeServer({
      [RUN]: () => Response.json({ error: "port busy" }, { status: 500 }),
    });
    const hook = await sweeper();
    await update(() => hook.current.setLive(true));
    await waitFor(() => expect(hook.current.error).toBe("port busy"));
    expect(hook.current.live).toBe(false);
    expect(hook.current.busy).toBe(false);
    expect(server.calls(RUN)).toBe(1);
  });

  it("calls an answer without a sweep an error", async () => {
    fakeServer({ [RUN]: () => ({ tool: "nanovna", result: { kind: "devices", devices: [] } }) });
    const hook = await sweeper();
    await update(() => hook.current.once(REQUEST));
    await waitFor(() => expect(hook.current.error).toBe("The instrument answered without a sweep"));
    expect(hook.current.sweep).toBeNull();
  });

  it("sweeps the newest range on the next pass", async () => {
    const first = deferred<unknown>();
    const server = fakeServer({ [RUN]: () => (server.calls(RUN) === 1 ? first.promise : SWEEP) });
    const hook = await sweeper();
    await update(() => hook.current.setLive(true));
    await waitFor(() => expect(server.calls(RUN)).toBe(1));
    await hook.rerender({ request: { ...REQUEST, start_hz: 7_000_000 }, enabled: true });
    await update(() => first.resolve(SWEEP));
    await waitFor(() => expect(server.calls(RUN)).toBeGreaterThanOrEqual(2));
    await update(() => hook.current.setLive(false));
    const [before, after] = server.requests(RUN);
    expect(await startHz(before)).toBe(1_000_000);
    expect(await startHz(after)).toBe(7_000_000);
  });

  it("holds the loop while hidden and resumes when shown", async () => {
    const server = fakeServer({ [RUN]: () => SWEEP });
    const hook = await sweeper({ request: REQUEST, enabled: false });
    await update(() => hook.current.setLive(true));
    await update(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(server.calls(RUN)).toBe(0);
    await hook.rerender({ request: REQUEST, enabled: true });
    await waitFor(() => expect(hook.current.count).toBeGreaterThanOrEqual(1));
    await update(() => hook.current.setLive(false));
  });

  it("stops live when the instrument goes away, and stays stopped when it returns", async () => {
    const server = fakeServer({ [RUN]: () => SWEEP });
    const hook = await sweeper();
    await update(() => hook.current.setLive(true));
    await waitFor(() => expect(hook.current.count).toBeGreaterThanOrEqual(1));
    await hook.rerender({ request: null, enabled: true });
    await waitFor(() => expect(hook.current.busy).toBe(false));
    expect(hook.current.live).toBe(false);
    const sent = server.calls(RUN);
    await hook.rerender({ request: REQUEST, enabled: true });
    await update(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(server.calls(RUN)).toBe(sent);
    expect(hook.current.live).toBe(false);
  });

  it("starts nothing more once unmounted mid-sweep", async () => {
    const pending = deferred<unknown>();
    const server = fakeServer({ [RUN]: () => pending.promise });
    const hook = await sweeper();
    await update(() => hook.current.setLive(true));
    await waitFor(() => expect(server.calls(RUN)).toBe(1));
    await hook.unmount();
    await update(() => pending.resolve(SWEEP));
    await update(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(server.calls(RUN)).toBe(1);
  });
});

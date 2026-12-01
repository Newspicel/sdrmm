import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DrawLoop } from "../../gl/drawLoop";
import type { SpectrumFrame } from "../../lib/frame";
import { renderHook } from "../../test/dom";
import { type SpectrumSocket, spectrumSocket } from "../../test/spectrumSocket";
import { useSpectrumRows } from "./BasebandView";

interface Shown {
  node: string;
  active: boolean;
}

const PORT = "baseband";
const STREAM = 7;
const RELEASE_MS = 60_000;

let socket: SpectrumSocket;
let made = 0;

async function chart(active = true) {
  const node = `decoder${++made}`;
  const latest: { current: SpectrumFrame | null } = { current: null };
  const invalidate = vi.fn<() => void>();
  const loop: { current: DrawLoop | null } = { current: { invalidate, dispose: vi.fn() } };
  const hook = await renderHook(
    (shown: Shown) => useSpectrumRows(shown.node, shown.active, latest, loop),
    { node, active },
  );
  socket.started(STREAM, node, PORT);
  return { node, hook, latest, loop, paints: invalidate };
}

beforeEach(() => {
  socket = spectrumSocket();
});

afterEach(() => socket.detach());

describe("useSpectrumRows", () => {
  it("holds the newest row and asks for a paint on each", async () => {
    const { latest, paints } = await chart();
    socket.push(STREAM, { bins: [1, 2] });
    expect(Array.from(latest.current?.bins ?? [])).toEqual([1, 2]);
    socket.push(STREAM, { bins: [3, 4] });
    expect(Array.from(latest.current?.bins ?? [])).toEqual([3, 4]);
    expect(paints).toHaveBeenCalledTimes(2);
  });

  it("asks the baseband port for 512 bins", async () => {
    const { node } = await chart();
    expect(socket.asked(node, PORT)).toEqual([
      { bins: 512, fps: 30, spectrum: true, overlap: "auto" },
    ]);
  });

  it("keeps a row that lands before the chart has a draw loop", async () => {
    const { latest, loop } = await chart();
    loop.current = null;
    socket.push(STREAM);
    expect(latest.current?.streamId).toBe(STREAM);
  });

  it("listens only while the spectrum is the view shown", async () => {
    const { node, hook, latest, paints } = await chart(false);
    socket.push(STREAM);
    expect(socket.asked(node, PORT)).toEqual([]);
    expect(latest.current).toBeNull();

    await hook.rerender({ node, active: true });
    socket.started(STREAM, node, PORT);
    socket.push(STREAM);
    expect(paints).toHaveBeenCalledTimes(1);

    await hook.rerender({ node, active: false });
    socket.push(STREAM);
    expect(paints).toHaveBeenCalledTimes(1);
  });

  it("moves with the node it charts", async () => {
    const { node, hook, latest } = await chart();
    const other = `${node}b`;
    await hook.rerender({ node: other, active: true });
    socket.started(STREAM + 1, other, PORT);

    socket.push(STREAM);
    expect(latest.current).toBeNull();
    socket.push(STREAM + 1);
    expect(latest.current?.streamId).toBe(STREAM + 1);
  });

  it("lets go when the chart closes", async () => {
    const { node, hook, latest, paints } = await chart();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    await hook.unmount();
    vi.advanceTimersByTime(RELEASE_MS);
    vi.useRealTimers();
    expect(socket.released(node, PORT)).toBe(1);
    socket.push(STREAM);
    expect(latest.current).toBeNull();
    expect(paints).not.toHaveBeenCalled();
  });
});

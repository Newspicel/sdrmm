import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ClientCommand } from "../lib/types";
import { render, update } from "../test/dom";
import { type Measured, untold, useDrawnFaces } from "./drawnFaces";

const face = (id: string, width: number, height: number): Measured => ({
  id,
  measured: { width, height },
});

function stubSocket() {
  const heard = new Set<(connected: boolean) => void>();
  return {
    sent: [] as ClientCommand[],
    send(command: ClientCommand) {
      this.sent.push(command);
    },
    isConnected: () => true,
    on: vi.fn((_kind: string, listener: (connected: boolean) => void) => {
      heard.add(listener);
      return () => heard.delete(listener);
    }),
    reconnect: () => {
      for (const listener of heard) {
        listener(true);
      }
    },
  };
}

function Probe({ socket, nodes }: { socket: ReturnType<typeof stubSocket>; nodes: Measured[] }) {
  useDrawnFaces(socket as never, 7, nodes);
  return null;
}

describe("untold", () => {
  it("names a face once and again when its size changes", () => {
    const told = new Map();
    expect(untold([face("a", 320.4, 200), { id: "b" }], told)).toEqual([
      { node: "a", size: { w: 320, h: 200 } },
    ]);
    expect(untold([face("a", 320.2, 200)], told)).toEqual([]);
    expect(untold([face("a", 320, 260)], told)).toHaveLength(1);
  });
});

describe("useDrawnFaces", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("reports sizes once they settle and all of them after a reconnect", async () => {
    const socket = stubSocket();
    await render(<Probe socket={socket} nodes={[face("a", 300, 100)]} />);
    expect(socket.sent).toEqual([]);
    await update(() => vi.advanceTimersByTime(200));
    const told = {
      type: "DrawnFaces",
      data: { workspace: 7, faces: [{ node: "a", size: { w: 300, h: 100 } }] },
    };
    expect(socket.sent).toEqual([told]);
    await update(() => socket.reconnect());
    expect(socket.sent).toEqual([told, told]);
  });
});

import { useCallback, useEffect, useRef } from "react";
import type { ClientCommand, DrawnFace, Size } from "../lib/types";
import type { SdrSocket } from "../lib/ws";

const SETTLE_MS = 150;

export interface Measured {
  id: string;
  measured?: { width?: number; height?: number };
}

/** Faces whose drawn size the server has not heard yet. `told` keeps what it has. */
export function untold(nodes: readonly Measured[], told: Map<string, Size>): DrawnFace[] {
  const faces: DrawnFace[] = [];
  for (const { id, measured } of nodes) {
    const w = Math.round(measured?.width ?? 0);
    const h = Math.round(measured?.height ?? 0);
    const held = told.get(id);
    if (w <= 0 || h <= 0 || (held?.w === w && held.h === h)) {
      continue;
    }
    told.set(id, { w, h });
    faces.push({ node: id, size: { w, h } });
  }
  return faces;
}

/** Tells the server how large each node is drawn, so what it places stays clear of them. */
export function useDrawnFaces(
  socket: Pick<SdrSocket, "on" | "isConnected"> & { send: (command: ClientCommand) => void },
  workspace: number,
  nodes: readonly Measured[],
): void {
  const latest = useRef(nodes);
  const told = useRef(new Map<string, Size>());
  const tell = useCallback(() => {
    if (!socket.isConnected()) {
      return;
    }
    const faces = untold(latest.current, told.current);
    if (faces.length > 0) {
      socket.send({ type: "DrawnFaces", data: { workspace, faces } });
    }
  }, [socket, workspace]);

  useEffect(() => {
    latest.current = nodes;
    const timer = window.setTimeout(tell, SETTLE_MS);
    return () => window.clearTimeout(timer);
  }, [nodes, tell]);

  useEffect(() => {
    told.current.clear();
    return socket.on("status", (connected) => {
      if (connected) {
        told.current.clear();
        tell();
      }
    });
  }, [socket, tell]);
}

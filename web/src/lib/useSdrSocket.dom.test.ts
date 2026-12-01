import type { QueryClient } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useSwitchStore } from "../canvas/switches";
import { renderHook, testQueryClient, update, waitFor } from "../test/dom";
import { STATE_KEY, TOOL_RUN_KEY } from "./api";
import { clientEvents, resetEvents } from "./diagnostics";
import { useLevelStore } from "./levels";
import type { ListenerRegistry } from "./listeners";
import { liveStores } from "./liveStore";
import { useRefusalStore } from "./refusals";
import type { ClientCommand, ServerEvent } from "./types";
import { useSdrSocket } from "./useSdrSocket";

interface FakeSocket {
  registry: ListenerRegistry;
  sent: ClientCommand[];
  connect: () => void;
  close: () => void;
  retryNow: () => void;
}

const made = vi.hoisted(() => ({ sockets: [] as unknown[] }));

vi.mock("./ws", async (load) => {
  const { ListenerRegistry: Registry } = await import("./listeners");
  class SdrSocket {
    readonly registry = new Registry();
    readonly sent: unknown[] = [];
    readonly connect = vi.fn();
    readonly close = vi.fn();
    readonly retryNow = vi.fn();
    constructor() {
      made.sockets.push(this);
    }
    on = this.registry.on.bind(this.registry);
    send = (command: unknown) => this.sent.push(command);
    isConnected = () => true;
    transport = () => "websocket";
  }
  return { ...(await load<typeof import("./ws")>()), SdrSocket };
});

const STREAMS = ["audio", "spectrum", "iq", "symbols", "video", "surface"] as const;
const REPORT = { bound: [], created: 0, opened: 0 };
const LEVELS: ServerEvent = {
  type: "ChannelLevels",
  data: { device_set: 1, levels: [{ channel: 0, level_db: -20, peak_db: -10, open: true }] },
};

async function opened(client: QueryClient = testQueryClient()) {
  const hook = await renderHook<string | null, ReturnType<typeof useSdrSocket>>(
    (workspaceError) => useSdrSocket(client, workspaceError),
    null,
  );
  const socket = made.sockets.at(-1) as FakeSocket | undefined;
  if (socket === undefined) {
    throw new Error("the hook opened no socket");
  }
  return { hook, socket };
}

function hear(socket: FakeSocket, event: ServerEvent): Promise<void> {
  return update(() => socket.registry.emit("event", event));
}

function status(socket: FakeSocket, up: boolean): Promise<void> {
  return update(() => socket.registry.emit("status", up));
}

function toasts(): string[] {
  return clientEvents()
    .filter((event) => event.source === "toast")
    .map((event) => event.message);
}

beforeEach(() => {
  made.sockets.length = 0;
  resetEvents();
  for (const { store } of liveStores()) {
    store.getState().reset();
  }
});

describe("useSdrSocket", () => {
  it("opens one socket, hands it back and retries it on request", async () => {
    const { hook, socket } = await opened();
    await hook.rerender(null);
    expect(made.sockets).toHaveLength(1);
    expect(socket.connect).toHaveBeenCalledOnce();
    expect(hook.current.socket).toBe(socket);
    hook.current.retrySocket();
    expect(socket.retryNow).toHaveBeenCalledOnce();
  });

  it("asks for diagnostics and says who is here each time the socket comes up", async () => {
    const { socket } = await opened();
    await status(socket, true);
    await status(socket, false);
    await status(socket, true);
    const greetings = socket.sent.filter(
      (command) => command.type === "SubscribeDiagnostics" || command.type === "Present",
    );
    expect(greetings.map((command) => command.type)).toEqual([
      "SubscribeDiagnostics",
      "Present",
      "SubscribeDiagnostics",
      "Present",
    ]);
  });

  it("empties what only an open socket keeps current when it drops, and says so", async () => {
    const { socket } = await opened();
    const empty = useLevelStore.getState().byDeviceSet;
    await status(socket, true);
    await hear(socket, LEVELS);
    await waitFor(() => expect(useLevelStore.getState().byDeviceSet).not.toEqual(empty));
    useRefusalStore.getState().flag("arr", "Calibrate failed", "action");
    await status(socket, false);
    expect(useLevelStore.getState().byDeviceSet).toEqual(empty);
    expect(Object.keys(useRefusalStore.getState().byNode)).toEqual(["arr"]);
    expect(toasts()).toEqual(["Lost the server: reconnecting"]);
  });

  it("reads what the server serves again on a greeting", async () => {
    const client = testQueryClient();
    client.setQueryData(STATE_KEY, {});
    client.setQueryData([...TOOL_RUN_KEY, { tool: "nanovna" }], {});
    const { socket } = await opened(client);
    await hear(socket, { type: "Hello", data: { revision: 1, protocol: 1 } });
    expect(client.getQueryState(STATE_KEY)?.isInvalidated).toBe(true);
    expect(client.getQueryState([...TOOL_RUN_KEY, { tool: "nanovna" }])?.isInvalidated).toBe(false);
  });

  it("ends what the client made of the workspace left and holds the next one's report", async () => {
    const { socket } = await opened();
    useRefusalStore.getState().flag("arr", "Calibrate failed", "action");
    await hear(socket, { type: "WorkspaceSwitched", data: { id: 2, by: "Ann", report: REPORT } });
    expect(useRefusalStore.getState().byNode).toEqual({});
    expect(useSwitchStore.getState().report).toBe(REPORT);
    expect(toasts()).toEqual(["Ann switched to another workspace"]);
  });

  it("keeps quiet about a switch this browser asked for", async () => {
    const { socket } = await opened();
    useSwitchStore.getState().expect(3);
    await hear(socket, { type: "WorkspaceSwitched", data: { id: 3, report: REPORT } });
    expect(toasts()).toEqual([]);
  });

  it("shows a server error and a workspace that failed to load", async () => {
    const { hook, socket } = await opened();
    await hear(socket, { type: "Error", data: { message: "No such node" } });
    await hook.rerender("HTTP 500");
    expect(toasts()).toEqual(["No such node", "Workspace: HTTP 500"]);
  });

  it("feeds the stream hubs from the socket until unmounted, then closes it", async () => {
    const { hook, socket } = await opened();
    const fed = () => STREAMS.map((kind) => socket.registry.count(kind));
    expect(fed()).toEqual(STREAMS.map(() => 1));
    await hook.unmount();
    expect(fed()).toEqual(STREAMS.map(() => 0));
    expect(socket.close).toHaveBeenCalledOnce();
  });
});

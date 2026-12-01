import { ListenerRegistry } from "../lib/listeners";
import { portHub } from "../lib/ports";
import { spectrumHub } from "../lib/spectrum";
import type { ClientCommand, StreamParams } from "../lib/types";

export interface Tuning {
  centerHz: number;
  spanHz: number;
  bins: readonly number[];
}

export const TUNED: Tuning = { centerHz: 100_000_000, spanHz: 2_000_000, bins: [10, 200, 30, 40] };

/** The socket behind the app's own port and spectrum hubs, held in memory until `detach`. */
export function spectrumSocket() {
  const sent: ClientCommand[] = [];
  const registry = new ListenerRegistry();
  const socket = {
    send: (command: ClientCommand) => sent.push(command),
    on: registry.on.bind(registry),
  };
  portHub.attach(socket);
  spectrumHub.attach(socket);
  return {
    /** What `node` asked of `port`, oldest first. */
    asked: (node: string, port: string): (StreamParams | undefined)[] =>
      sent.flatMap((command) =>
        command.type === "SubscribePort" && command.data.node === node && command.data.port === port
          ? [command.data.params ?? undefined]
          : [],
      ),
    /** How often the hubs let go of `port` on `node`. */
    released: (node: string, port: string): number =>
      sent.filter(
        (command) =>
          command.type === "UnsubscribePort" &&
          command.data.node === node &&
          command.data.port === port,
      ).length,
    started: (streamId: number, node: string, port: string) =>
      registry.emit("event", {
        type: "PortStream",
        data: { stream_id: streamId, node, port, source: "radio", kind: "spectrum" },
      }),
    push: (streamId: number, over: Partial<Tuning> = {}) => {
      const { centerHz, spanHz, bins } = { ...TUNED, ...over };
      registry.emit("spectrum", {
        streamId,
        seq: 0,
        timestamp: 0n,
        centerHz,
        spanHz,
        dbMin: -110,
        dbMax: -20,
        floorDb: -100,
        bins: Uint8Array.from(bins),
      });
    },
    detach: () => {
      spectrumHub.detach();
      portHub.detach();
    },
  };
}

export type SpectrumSocket = ReturnType<typeof spectrumSocket>;

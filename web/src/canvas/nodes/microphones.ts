import { create } from "zustand";
import { omitNodes } from "../../lib/byNode";
import type { Microphone } from "./useMicrophone";

const UNOWNED: Microphone = {
  keyed: false,
  latched: false,
  live: false,
  level: 0,
  error: null,
  key: () => undefined,
  unkey: () => undefined,
  release: () => undefined,
};

interface Microphones {
  byNode: Readonly<Record<string, Microphone>>;
}

/** What each microphone's one owner publishes; its faces only read and key it. */
const useMicrophones = create<Microphones>()(() => ({ byNode: {} }));

export function publishMicrophone(node: string, microphone: Microphone): void {
  useMicrophones.setState((held) => ({ byNode: { ...held.byNode, [node]: microphone } }));
}

export function dropMicrophone(node: string): void {
  useMicrophones.setState((held) => ({ byNode: omitNodes(held.byNode, [node]) }));
}

export function microphoneOf(node: string): Microphone {
  return useMicrophones.getState().byNode[node] ?? UNOWNED;
}

export function useMicrophoneOf(node: string): Microphone {
  return useMicrophones((held) => held.byNode[node] ?? UNOWNED);
}

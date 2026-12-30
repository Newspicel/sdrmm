import { useCallback, useEffect, useLayoutEffect, useReducer, useRef, useState } from "react";
import { onDevicesSettled } from "../../lib/audio/devices";
import { encodeMicrophonePcm } from "../../lib/microphone";
import { type Capture, startCapture } from "../../lib/microphoneCapture";
import { messageOf } from "../../lib/refusals";
import type { SendMode } from "../../lib/types";
import type { SdrSocket } from "../../lib/ws";

export interface MicrophoneOptions {
  /** The microphone to open by name, or null for the system one. */
  input: string | null;
  send: SendMode;
  /** The microphone's audio reaches a listener: an armed transmitter, a speaker, a chat. */
  heard: boolean;
  /** The talk key is held for this microphone. */
  held: boolean;
}

export interface Microphone {
  /** Keyed by hand: the button or the talk key. */
  keyed: boolean;
  /** The button stays keyed after it is let go. */
  latched: boolean;
  /** Every frame the open microphone hears goes up the socket. */
  live: boolean;
  level: number;
  error: string | null;
  key: (latch?: boolean) => void;
  unkey: () => void;
  /** Lets go of the button, which a latch survives. */
  release: () => void;
}

/** Push to talk sends on the key; the other modes always send and leave the gate to the server. */
export function sends(send: SendMode, keyed: boolean): boolean {
  return keyed || send !== "push_to_talk";
}

export interface MicrophoneState {
  pressed: boolean;
  latched: boolean;
  error: string | null;
  send: SendMode;
  /** Bumped to open the microphone again after it failed to open. */
  attempt: number;
}

export type MicrophoneEvent =
  | { type: "key"; latch?: boolean }
  | { type: "unkey" }
  | { type: "release" }
  | { type: "send"; send: SendMode }
  | { type: "opened" }
  | { type: "devices" }
  | { type: "failed"; error: string };

const LET_GO = { pressed: false, latched: false };

export function microphoneIdle(send: SendMode): MicrophoneState {
  return { pressed: false, latched: false, error: null, send, attempt: 0 };
}

/** A failed open waits for the next key press, send mode or device change, which tries it again. */
export function microphoneState(state: MicrophoneState, event: MicrophoneEvent): MicrophoneState {
  switch (event.type) {
    case "key":
      return {
        ...state,
        pressed: true,
        latched: state.latched || event.latch === true,
        error: null,
        attempt: retried(state),
      };
    case "unkey":
      return { ...state, ...LET_GO };
    case "release":
      return state.latched ? state : { ...state, pressed: false };
    case "send":
      return { ...state, ...LET_GO, send: event.send, error: null, attempt: retried(state) };
    case "opened":
      return state.error === null ? state : { ...state, error: null };
    case "devices":
      return state.error === null ? state : { ...state, attempt: retried(state) };
    case "failed":
      return { ...state, ...LET_GO, error: event.error };
  }
}

function retried(state: MicrophoneState): number {
  return state.error === null ? state.attempt : state.attempt + 1;
}

const LEVEL_TICK_MS = 100;

export interface PeakTicker {
  hold: (peak: number) => void;
  stop: () => void;
}

/** Holds the loudest frame peak and publishes it once a tick, so the face redraws per tick. */
export function peakTicker(publish: (peak: number) => void): PeakTicker {
  let held = 0;
  const timer = setInterval(() => {
    publish(held);
    held = 0;
  }, LEVEL_TICK_MS);
  return {
    hold: (peak) => {
      held = Math.max(held, peak);
    },
    stop: () => clearInterval(timer),
  };
}

/**
 * Opens the microphone while something hears it, and sends its frames up the socket. Push to talk
 * keeps it open between keys: opening takes long enough to lose the first words.
 */
export function useMicrophone(
  node: string,
  socket: SdrSocket,
  options: MicrophoneOptions,
): Microphone {
  const [state, dispatch] = useReducer(microphoneState, options.send, microphoneIdle);
  const [level, setLevel] = useState(0);
  const [running, setRunning] = useState(true);
  if (state.send !== options.send) {
    dispatch({ type: "send", send: options.send });
  }
  if (!options.heard && state.pressed) {
    dispatch({ type: "unkey" });
  }
  const keyed = state.pressed || options.held;
  const { attempt } = state;
  const { input, heard } = options;
  const sending = heard && sends(options.send, keyed);
  const gate = useRef(sending);
  useLayoutEffect(() => {
    gate.current = sending;
  }, [sending]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: a new attempt is what opens it again
  useEffect(() => {
    if (!heard) {
      return;
    }
    let stopped = false;
    let capture: Capture | null = null;
    const meter = peakTicker(setLevel);
    startCapture(
      (frame, peak) => {
        if (!gate.current) {
          return;
        }
        socket.send({ type: "Speak", data: { node, pcm: encodeMicrophonePcm(frame) } });
        meter.hold(peak);
      },
      input,
      {
        onEnded: (reason) => {
          if (!stopped) {
            dispatch({ type: "failed", error: reason.message });
          }
        },
        onRunning: (flowing) => {
          if (!stopped) {
            setRunning(flowing);
          }
        },
      },
    ).then(
      (started) => {
        if (stopped) {
          started.stop();
        } else {
          capture = started;
          dispatch({ type: "opened" });
        }
      },
      (failure: unknown) => {
        if (!stopped) {
          dispatch({ type: "failed", error: messageOf(failure) });
        }
      },
    );
    return () => {
      stopped = true;
      capture?.stop();
      meter.stop();
      setLevel(0);
      setRunning(true);
    };
    // oxlint-disable-next-line react/exhaustive-effect-dependencies -- a new attempt is what opens it again
  }, [heard, node, socket, input, attempt]);

  useEffect(
    () => (heard ? onDevicesSettled(() => dispatch({ type: "devices" })) : undefined),
    [heard],
  );

  const release = useCallback(() => dispatch({ type: "release" }), []);
  useEffect(() => {
    window.addEventListener("blur", release);
    return () => window.removeEventListener("blur", release);
  }, [release]);

  const key = useCallback((latch = false) => dispatch({ type: "key", latch }), []);
  const unkey = useCallback(() => dispatch({ type: "unkey" }), []);

  return {
    keyed,
    latched: state.latched,
    live: sending && running && state.error === null,
    level,
    error: state.error,
    key,
    unkey,
    release,
  };
}

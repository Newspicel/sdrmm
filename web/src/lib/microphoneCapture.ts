import { inputIdOf } from "./audio/devices";
import { FrameChunker, peakOf } from "./microphone";

const PROCESSOR_NAME = "sdr-microphone-capture";

const processorSource = `
"use strict";
class CaptureProcessor extends AudioWorkletProcessor {
  process(inputs) {
    const channel = inputs[0] && inputs[0][0];
    if (channel && channel.length > 0) {
      const block = channel.slice();
      this.port.postMessage(block, [block.buffer]);
    }
    return true;
  }
}
registerProcessor(${JSON.stringify(PROCESSOR_NAME)}, CaptureProcessor);
`;

export interface Capture {
  stop(): void;
}

export interface CaptureWatch {
  /** The microphone went away by itself; the capture is already closed. */
  onEnded: (reason: Error) => void;
  /** Whether the browser lets frames flow, which it may withhold until a gesture. */
  onRunning: (running: boolean) => void;
}

/**
 * Opens the microphone named `input`, or the system one, and hands back 20 ms frames at the uplink rate until stopped. The context
 * runs at the device rate, since Firefox refuses a microphone on a context of another rate, and
 * the chunker resamples. Any failure on the way stops the microphone again.
 */
export async function startCapture(
  onFrame: (frame: Float32Array, peak: number) => void,
  input: string | null,
  watch: CaptureWatch,
): Promise<Capture> {
  const deviceId = input === null ? undefined : { exact: await inputIdOf(input) };
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: { channelCount: 1, echoCancellation: false, noiseSuppression: false, deviceId },
  });
  const tracks = stream.getTracks();
  const url = URL.createObjectURL(new Blob([processorSource], { type: "text/javascript" }));
  const undo = [() => URL.revokeObjectURL(url), ...tracks.map((track) => (): void => track.stop())];
  const stop = (): void => {
    for (const step of undo.splice(0).toReversed()) {
      step();
    }
  };
  try {
    const context = new AudioContext();
    undo.push(() => void context.close());
    undo.push(keepRunning(context, watch.onRunning));
    undo.push(await tapStream(context, stream, url, onFrame));
    undo.push(
      watchEnd(tracks, () => {
        stop();
        watch.onEnded(disconnected());
      }),
    );
    return { stop };
  } catch (error) {
    stop();
    throw error;
  }
}

function disconnected(): Error {
  return new Error("Microphone disconnected");
}

function watchEnd(tracks: readonly MediaStreamTrack[], ended: () => void): () => void {
  if (tracks.some((track) => track.readyState === "ended")) {
    throw disconnected();
  }
  for (const track of tracks) {
    track.addEventListener("ended", ended);
  }
  return () => {
    for (const track of tracks) {
      track.removeEventListener("ended", ended);
    }
  };
}

const GESTURES = ["pointerdown", "keydown"] as const;

function keepRunning(context: AudioContext, onRunning: (running: boolean) => void): () => void {
  const resume = (): void => {
    if (context.state !== "running" && context.state !== "closed") {
      context.resume().catch(() => {});
    }
  };
  const report = (): void => onRunning(context.state === "running");
  context.addEventListener("statechange", report);
  for (const gesture of GESTURES) {
    document.addEventListener(gesture, resume, true);
  }
  report();
  resume();
  return () => {
    context.removeEventListener("statechange", report);
    for (const gesture of GESTURES) {
      document.removeEventListener(gesture, resume, true);
    }
  };
}

async function tapStream(
  context: AudioContext,
  stream: MediaStream,
  url: string,
  onFrame: (frame: Float32Array, peak: number) => void,
): Promise<() => void> {
  await context.audioWorklet.addModule(url);
  const chunker = new FrameChunker(context.sampleRate, (frame) => onFrame(frame, peakOf(frame)));
  const source = context.createMediaStreamSource(stream);
  const tap = new AudioWorkletNode(context, PROCESSOR_NAME, {
    numberOfInputs: 1,
    numberOfOutputs: 0,
    channelCount: 1,
  });
  tap.port.onmessage = (event: MessageEvent<Float32Array>) => chunker.push(event.data);
  source.connect(tap);
  return () => {
    tap.port.onmessage = null;
    source.disconnect();
  };
}

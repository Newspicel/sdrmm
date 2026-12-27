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

/**
 * Opens the microphone named `input`, or the system one, and hands back 20 ms frames at the uplink rate until stopped. The context
 * runs at the device rate, since Firefox refuses a microphone on a context of another rate, and
 * the chunker resamples. Any failure on the way stops the microphone again.
 */
export async function startCapture(
  onFrame: (frame: Float32Array, peak: number) => void,
  input: string | null,
): Promise<Capture> {
  const deviceId = input === null ? undefined : { exact: await inputIdOf(input) };
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: { channelCount: 1, echoCancellation: false, noiseSuppression: false, deviceId },
  });
  const url = URL.createObjectURL(new Blob([processorSource], { type: "text/javascript" }));
  let context: AudioContext | null = null;
  const release = (): void => {
    for (const track of stream.getTracks()) {
      track.stop();
    }
    URL.revokeObjectURL(url);
    void context?.close();
  };
  try {
    context = new AudioContext();
    const untap = await tapStream(context, stream, url, onFrame);
    return {
      stop() {
        untap();
        release();
      },
    };
  } catch (error) {
    release();
    throw error;
  }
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

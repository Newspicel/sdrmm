import type { Node, NodeProps } from "@xyflow/react";
import {
  type ComponentType,
  type CSSProperties,
  type LazyExoticComponent,
  lazy,
  Suspense,
} from "react";
import { rem } from "../../lib/prefs";
import type { NodeKind, PatchNode } from "../../lib/types";
import type { FlowData } from "../Canvas";
import { nodeMinSize, nodeSize } from "../graph";
import { FaceErrorBoundary } from "./FaceErrorBoundary";
import { CanvasSurface } from "./NodeShell";

type Face = ComponentType<{ node: PatchNode }>;

/// A lazy component that a failed import replaces with a fresh one, so a retry fetches again:
/// React keeps a rejected lazy rejected for good.
export function retryingLazy(load: () => Promise<Face>): () => LazyExoticComponent<Face> {
  let current: LazyExoticComponent<Face>;
  const fresh = (): LazyExoticComponent<Face> =>
    lazy(() =>
      load().then(
        (face) => ({ default: face }),
        (error: unknown) => {
          current = fresh();
          throw error;
        },
      ),
    );
  current = fresh();
  return () => current;
}

/// A face whose code loads the first time a node of its kind is drawn, so startup carries none.
function lazyFace<K extends string>(load: () => Promise<Record<K, Face>>, name: K): Face {
  const loaded = retryingLazy(() => load().then((module) => module[name]));
  return function LazyFace({ node }: { node: PatchNode }) {
    const Loaded = loaded();
    return (
      <Suspense fallback={null}>
        <Loaded node={node} />
      </Suspense>
    );
  };
}

function mount(Face: Face) {
  return function FaceNode({ data }: NodeProps<Node<FlowData>>) {
    return (
      <CanvasSurface>
        <FaceErrorBoundary node={data.node}>
          <Face node={data.node} />
        </FaceErrorBoundary>
      </CanvasSurface>
    );
  };
}

const ProcessorFace = lazyFace(() => import("./ArrayProcessorFace"), "ArrayProcessorFace");

/** Kinds with a face of their own. Every other kind is an array processor, drawn from its type. */
const FACES: Partial<Record<NodeKind, Face>> = {
  device: lazyFace(() => import("./DeviceFace"), "DeviceFace"),
  gps: lazyFace(() => import("./GpsFace"), "GpsFace"),
  channel: lazyFace(() => import("./ChannelFace"), "ChannelFace"),
  event_output: lazyFace(() => import("./EventOutputFace"), "EventOutputFace"),
  scope: lazyFace(() => import("./ScopeFace"), "ScopeFace"),
  speaker: lazyFace(() => import("./SpeakerFace"), "SpeakerFace"),
  map: lazyFace(() => import("./MapFace"), "MapFace"),
  signal_map: lazyFace(() => import("./SignalMapFace"), "SignalMapFace"),
  propagation: lazyFace(() => import("./PropagationFace"), "PropagationFace"),
  readout: lazyFace(() => import("./ReadoutFace"), "ReadoutFace"),
  decoder_log: lazyFace(() => import("./DecoderLogFace"), "DecoderLogFace"),
  trunk: lazyFace(() => import("./TrunkFace"), "TrunkFace"),
  spectrum_monitor: lazyFace(() => import("./SpectrumMonitorFace"), "SpectrumMonitorFace"),
  atlas: lazyFace(() => import("./AtlasFace"), "AtlasFace"),
  event_filter: lazyFace(() => import("./EventFilterFace"), "EventFilterFace"),
  video: lazyFace(() => import("./VideoFace"), "VideoFace"),
  recorder: lazyFace(() => import("./RecorderFaces"), "RecorderFace"),
  audio_recorder: lazyFace(() => import("./RecorderFaces"), "AudioRecorderFace"),
  network_export: lazyFace(() => import("./NetworkExportFace"), "NetworkExportFace"),
  stream_out: lazyFace(() => import("./StreamOutFace"), "StreamOutFace"),
  export: lazyFace(() => import("./ExportFace"), "ExportFace"),
  scanner: lazyFace(() => import("./ScannerFace"), "ScannerFace"),
  hunt: lazyFace(() => import("./HuntFace"), "HuntFace"),
  schedule: lazyFace(() => import("./ScheduleFace"), "ScheduleFace"),
  satellite: lazyFace(() => import("./SatelliteFace"), "SatelliteFace"),
  rotator: lazyFace(() => import("./RotatorFace"), "RotatorFace"),
  aim: lazyFace(() => import("./AimFace"), "AimFace"),
  sky_scan: lazyFace(() => import("./SkyScanFace"), "SkyScanFace"),
  star_tracker: lazyFace(() => import("./StarTrackerFace"), "StarTrackerFace"),
  spectrometer: lazyFace(() => import("./SpectrometerFace"), "SpectrometerFace"),
  sky_map: lazyFace(() => import("./SkyMapFace"), "SkyMapFace"),
  triangulation: lazyFace(() => import("./TriangulationFace"), "TriangulationFace"),
  array: lazyFace(() => import("./ArrayFace"), "ArrayFace"),
  audio_file: lazyFace(() => import("./AudioFileFace"), "AudioFileFace"),
  microphone: lazyFace(() => import("./MicrophoneFace"), "MicrophoneFace"),
  encoder: lazyFace(() => import("./EncoderFace"), "EncoderFace"),
  transmit: lazyFace(() => import("./TransmitFace"), "TransmitFace"),
  transmit_array: lazyFace(() => import("./TransmitArrayFace"), "TransmitArrayFace"),
  transcriber: lazyFace(() => import("./TranscriberFace"), "TranscriberFace"),
  note: lazyFace(() => import("./NoteFace"), "NoteFace"),
  voice_chat: lazyFace(() => import("./VoiceChatFace"), "VoiceChatFace"),
};

const PROCESSOR_FLOW = "processor";

/** A node's face: its kind's own, or the one every array processor shares. */
export function NodeFace({ node }: { node: PatchNode }) {
  const Face = FACES[node.kind];
  return Face === undefined ? <ProcessorFace node={node} /> : <Face node={node} />;
}

/** The React Flow type that draws a node of `kind`. */
export function flowTypeOf(kind: NodeKind): string {
  return kind in FACES ? kind : PROCESSOR_FLOW;
}

export const NODE_TYPES: Record<string, ComponentType<NodeProps<Node<FlowData>>>> = {
  ...Object.fromEntries(Object.entries(FACES).map(([kind, Face]) => [kind, mount(Face)])),
  [PROCESSOR_FLOW]: mount(ProcessorFace),
};

export function faceSize(node: PatchNode): CSSProperties {
  const size = nodeSize(node);
  return { width: size.h === undefined ? rem(size.w) : "100%", height: "100%" };
}

/// A rack slot may be narrower than a face can draw; the slot scrolls rather than squeezing it.
export function rackFaceSize(node: PatchNode): CSSProperties {
  return { minWidth: rem(nodeMinSize(node, []).w) };
}

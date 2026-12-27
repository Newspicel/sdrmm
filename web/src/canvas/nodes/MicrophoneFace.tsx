import { useEffect, useRef } from "react";
import { Button } from "../../components/BaseControls";
import { BTN, BTN_DANGER_ARMED } from "../../components/controls";
import { Chips } from "../../components/face/Chips";
import { MeterBar } from "../../components/face/Meter";
import { VOICE_CHAT_LIMITS } from "../../lib/limits";
import { peakDb } from "../../lib/microphone";
import type { PatchNode, PatchNodeOf, VoiceGateSettings } from "../../lib/types";
import { useWorkspaceNow, useWorkspaceSelect } from "../context";
import { patchNode } from "../graph";
import { Inspect, InspectSection } from "../inspector";
import { reachesListener } from "./airState";
import { GateControls } from "./GateControls";
import { MicrophoneInputChip } from "./MicrophoneInputChip";
import { microphoneOf, useMicrophoneOf } from "./microphones";
import { FaceBody, NodeShell } from "./NodeShell";
import { withMicrophoneGate } from "./transmit";
import type { Microphone } from "./useMicrophone";
import { SEND_MODES } from "./voiceChat";

const KEY_HINT = "Hold to talk, or hold Space. Shift-click to latch, click again to release";
const UNHEARD_HINT = "Nothing hears it";
const KEYLESS_HINT = "Sends without the key";

type MicrophoneSettings = PatchNodeOf<"microphone">["data"];

export function MicrophoneFace({ node }: { node: PatchNode }) {
  if (node.kind !== "microphone") {
    return null;
  }
  return <MicrophoneNodeFace node={node} />;
}

function stateOf(microphone: Microphone, settings: MicrophoneSettings): string | undefined {
  if (microphone.error !== null) {
    return "failed";
  }
  if (!microphone.live) {
    return undefined;
  }
  return settings.send === "voice_activity" ? "listening" : "sending";
}

function gateOf(settings: MicrophoneSettings): VoiceGateSettings {
  return {
    mode: settings.send,
    threshold_db: settings.threshold_db,
    hang_ms: settings.hang_ms,
    volume: VOICE_CHAT_LIMITS.volume_seed,
  };
}

function keyHint(heard: boolean, keys: boolean, error: string | null): string {
  if (error !== null) {
    return error;
  }
  if (!heard) {
    return UNHEARD_HINT;
  }
  return keys ? KEY_HINT : KEYLESS_HINT;
}

/** Keys the microphone from one button, and lets go when that button leaves the screen. */
function useTalkButton(node: string) {
  const holding = useRef(false);
  const release = (): void => {
    if (holding.current) {
      holding.current = false;
      microphoneOf(node).release();
    }
  };
  const key = (latch = false): void => {
    holding.current = true;
    microphoneOf(node).key(latch);
  };
  useEffect(
    () => () => {
      if (holding.current) {
        holding.current = false;
        microphoneOf(node).release();
      }
    },
    [node],
  );
  return { key, release };
}

function MicrophoneNodeFace({ node }: { node: PatchNodeOf<"microphone"> }) {
  const now = useWorkspaceNow();
  const heard = useWorkspaceSelect((workspace) =>
    reachesListener(workspace.resolved, workspace.graph.nodes, workspace.deviceSets, node.id),
  );
  const keys = node.data.send === "push_to_talk";
  const microphone = useMicrophoneOf(node.id);
  const { key, release } = useTalkButton(node.id);
  const edit = (next: Partial<VoiceGateSettings>): void =>
    now().edit((snapshot) => ({
      ...snapshot,
      graph: patchNode(snapshot.graph, node.id, (current) => withMicrophoneGate(current, next)),
    }));

  return (
    <NodeShell
      node={node}
      title="Microphone"
      category="source"
      subtitle={stateOf(microphone, node.data)}
    >
      <FaceBody>
        <div className="flex items-center gap-2 p-2">
          <Button
            type="button"
            className={`nodrag ${microphone.keyed ? BTN_DANGER_ARMED : BTN}`}
            aria-pressed={microphone.keyed}
            disabled={!heard || !keys}
            title={keyHint(heard, keys, microphone.error)}
            onPointerDown={(event) => {
              if (microphone.latched) {
                microphone.unkey();
              } else {
                key(event.shiftKey);
              }
            }}
            onBlur={release}
            onPointerUp={release}
            onPointerLeave={release}
            onPointerCancel={release}
            onKeyDown={(event) => {
              if (event.key === " " && !event.repeat) {
                key();
              }
            }}
            onKeyUp={(event) => {
              if (event.key === " ") {
                release();
              }
            }}
          >
            {microphone.latched ? "Latched" : "Talk"}
          </Button>
          <span className="min-w-0 flex-1">
            <MeterBar
              label="Microphone level"
              value={microphone.level}
              fill={microphone.error === null ? "bg-accent" : "bg-danger"}
            />
          </span>
        </div>
      </FaceBody>
      <Inspect node={node.id}>
        <InspectSection>
          <Chips inset="none">
            <MicrophoneInputChip node={node} />
            <GateControls
              name="Microphone"
              gate={gateOf(node.data)}
              modes={SEND_MODES}
              levelDb={microphone.live ? peakDb(microphone.level) : undefined}
              open={microphone.live && node.data.send !== "voice_activity"}
              onEdit={edit}
            />
          </Chips>
        </InspectSection>
      </Inspect>
    </NodeShell>
  );
}

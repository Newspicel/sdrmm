import { useMutation } from "@tanstack/react-query";
import { AudioControls } from "../../components/AudioControls";
import { Button } from "../../components/BaseControls";
import { audioChainActive } from "../../components/channelSettings";
import { FACE_BTN } from "../../components/controls";
import { Chips } from "../../components/face/Chips";
import { formatHz } from "../../components/format";
import { SettingsForm } from "../../components/SettingsForm";
import { SignalRow } from "../../components/SignalRow";
import { settingsSummary } from "../../components/settingsSummary";
import { nodeAction } from "../../lib/api";
import { useMessageDrafts } from "../../lib/messageDrafts";
import { clearAction, flagAction } from "../../lib/refusals";
import type { Settings } from "../../lib/settingsForm";
import type {
  AudioProcessing,
  EncoderDescriptor,
  EventKind,
  ParamChoice,
  PatchNode,
  PatchNodeOf,
} from "../../lib/types";
import { useWorkspaceNow, useWorkspaceSelect } from "../context";
import { nodeOf, patchNode } from "../graph";
import { Inspect, InspectSection } from "../inspector";
import { AirLabel } from "./AirLabel";
import { AnswerList } from "./AnswerList";
import { airOf, transmitterOf } from "./airState";
import { useBasebandLevel } from "./basebandLevel";
import { FaceState, StateValue } from "./FaceState";
import { FaceBody, FaceFooter, NodeShell } from "./NodeShell";
import { encoderSettings, transmitStatusOf, withEncoderSettings } from "./transmit";

const NO_CHOICES: readonly ParamChoice[] = [];
const NO_MESSAGE: Settings = {};
const NO_ANSWERS: readonly EventKind[] = [];
const SEND_ACTION = "Send";
const WIDTH_KEY = "bandwidth_hz";

export function EncoderFace({ node }: { node: PatchNode }) {
  if (node.kind !== "encoder") {
    return null;
  }
  return <EncoderNodeFace node={node} />;
}

function EncoderNodeFace({ node }: { node: PatchNodeOf<"encoder"> }) {
  const now = useWorkspaceNow();
  const descriptor = useWorkspaceSelect((workspace) =>
    workspace.context.encoderTypes?.find((type) => type.type_id === node.data.encoder_type),
  );
  const settings = encoderSettings(node.data.settings, descriptor);
  const message = useMessageDrafts((held) => held.byNode[node.id] ?? NO_MESSAGE);
  const draft = useMessageDrafts((held) => held.draft);
  const form = descriptor?.message ?? [];
  const answers = descriptor?.answers ?? NO_ANSWERS;
  const audio = node.data.audio ?? {};
  const voice = descriptor !== undefined && (descriptor.input ?? "audio") === "audio";
  const widthHz = encoderWidthHz(settings, descriptor);
  const transmitter = useWorkspaceSelect((workspace) =>
    transmitterOf(workspace.resolved, workspace.graph.nodes, node.id),
  );
  const air = useWorkspaceSelect((workspace) =>
    airOf(transmitter === null ? null : transmitStatusOf(workspace.deviceSets, transmitter)),
  );
  const edit = (change: (current: PatchNode) => PatchNode): void =>
    now().edit((snapshot) => ({
      ...snapshot,
      graph: patchNode(snapshot.graph, node.id, change),
    }));
  const editAudio = (next: AudioProcessing) =>
    edit((current) =>
      current.kind === "encoder" ? { ...current, data: { ...current.data, audio: next } } : current,
    );
  const send = useMutation({
    mutationFn: () => nodeAction(node.id, { action: "send", with: { message } }),
    onSuccess: () => clearAction(node.id, SEND_ACTION),
    onError: (error: Error) => flagAction(node.id, SEND_ACTION, error),
  });
  const messageForm = (
    <SettingsForm
      form={form}
      settings={message}
      choices={NO_CHOICES}
      onSettings={(next) => draft(node.id, next)}
    />
  );

  return (
    <NodeShell
      node={node}
      title={descriptor?.name ?? node.data.encoder_type}
      subtitle={air === null ? "Encoder" : <AirLabel air={air} />}
      category="encoder"
      badge={
        <span className="flex gap-1.5">
          {widthHz !== null && <span title="Signal bandwidth">{formatHz(widthHz)}</span>}
          {audioChainActive(audio) && <span title="Audio processing on">FX</span>}
        </span>
      }
    >
      <FaceBody>
        <EncoderState
          node={node.id}
          descriptor={descriptor}
          settings={settings}
          transmitter={transmitter}
        />
        {answers.length > 0 && (
          <div className="flex flex-col gap-2 p-2 pt-0">
            <AnswerList node={node.id} answers={answers} />
            <Chips inset="none">{messageForm}</Chips>
          </div>
        )}
      </FaceBody>
      <Inspect node={node.id}>
        {descriptor !== undefined && (descriptor.settings ?? []).length > 0 && (
          <InspectSection>
            <Chips inset="none">
              <SettingsForm
                form={descriptor.settings ?? []}
                settings={settings}
                choices={NO_CHOICES}
                onSettings={(next) => edit((current) => withEncoderSettings(current, next))}
              />
            </Chips>
          </InspectSection>
        )}
        {voice && (
          <InspectSection label="Audio">
            <Chips inset="none">
              <AudioControls audio={audio} onAudio={editAudio} />
            </Chips>
          </InspectSection>
        )}
        {form.length > 0 && (
          <InspectSection label="Message">
            <Chips inset="none">{messageForm}</Chips>
          </InspectSection>
        )}
      </Inspect>
      {form.length > 0 && (
        <FaceFooter>
          <Button
            type="button"
            className={FACE_BTN}
            title="Sends this message once"
            disabled={send.isPending}
            onClick={() => send.mutate()}
          >
            Send
          </Button>
        </FaceFooter>
      )}
    </NodeShell>
  );
}

/** The width the header shows: the encoder's own `bandwidth_hz` setting, else its default. */
function encoderWidthHz(settings: Settings, descriptor: EncoderDescriptor | undefined) {
  const own = settings[WIDTH_KEY];
  const width = typeof own === "number" ? own : descriptor?.bandwidth_hz;
  return width !== undefined && Number.isFinite(width) && width > 0 ? width : null;
}

/**
 * The same two rows a decoder shows: what it needs or where it sends in the place of the dial,
 * and the level of the signal it sends.
 */
function EncoderState({
  node,
  descriptor,
  settings,
  transmitter,
}: {
  node: string;
  descriptor: EncoderDescriptor | undefined;
  settings: Settings;
  transmitter: string | null;
}) {
  const level = useBasebandLevel(node);
  const need = descriptor === undefined ? "Mode not loaded" : null;
  const target = useWorkspaceSelect((workspace) =>
    transmitter === null ? undefined : nodeOf(workspace.graph, transmitter)?.label,
  );
  const changed = settingsSummary(descriptor?.settings ?? [], settings).filter(
    (row) => row.key !== WIDTH_KEY,
  );
  return (
    <div className="@container flex flex-col gap-1 p-2">
      <FaceState need={need}>
        <StateValue label="To">{target}</StateValue>
        {changed.map((row) => (
          <StateValue key={row.key} label={row.label}>
            {row.value}
          </StateValue>
        ))}
      </FaceState>
      <SignalRow level={level} />
    </div>
  );
}

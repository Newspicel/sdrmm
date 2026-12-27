import { ChoiceChip } from "../../components/face/Chips";
import { picksDevices } from "../../lib/audio/devices";
import type { PatchNodeOf } from "../../lib/types";
import { useWorkspaceNow } from "../context";
import { patchNode } from "../graph";
import { DeviceNamesRow } from "./DeviceNamesRow";
import { withMicrophone } from "./transmit";
import { deviceMissing, SYSTEM_DEVICE, useAudioDevices } from "./useAudioDevices";

const TITLE = "The microphone it opens on this machine";

/** The system microphone as a choice; a device has a name, so never this one. */
const SYSTEM_CHOICE = "";

interface Choice {
  readonly value: string;
  readonly label: string;
}

export function inputChoices(
  names: readonly string[],
  input: string | null,
  missing: boolean,
): Choice[] {
  const choices = [
    { value: SYSTEM_CHOICE, label: SYSTEM_DEVICE },
    ...names.map((name) => ({ value: name, label: name })),
  ];
  if (input !== null && !names.includes(input)) {
    choices.push({ value: input, label: missing ? `${input} (not connected)` : input });
  }
  return choices;
}

export function MicrophoneInputChip({ node }: { node: PatchNodeOf<"microphone"> }) {
  const now = useWorkspaceNow();
  const { listed, refresh } = useAudioDevices("audioinput");
  const input = node.data.input ?? null;
  const missing = deviceMissing(input, listed);
  const names = listed?.devices.map((device) => device.name) ?? [];
  const pick = (next: string): void =>
    now().edit((snapshot) => ({
      ...snapshot,
      graph: patchNode(snapshot.graph, node.id, (current) =>
        withMicrophone(current, { input: next === SYSTEM_CHOICE ? null : next }),
      ),
    }));
  return (
    <>
      <ChoiceChip
        label="In"
        value={input ?? SYSTEM_CHOICE}
        options={inputChoices(names, input, missing)}
        title={missing ? `${input} is not connected` : TITLE}
        quiet={input === null}
        tone={missing ? "warn" : undefined}
        disabled={!picksDevices("audioinput")}
        onChange={pick}
      />
      <DeviceNamesRow listed={listed} refresh={refresh} />
    </>
  );
}

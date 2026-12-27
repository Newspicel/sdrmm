import { useLayoutEffect } from "react";
import { useCanEdit } from "../../lib/role";
import type { PatchNode, PatchNodeOf } from "../../lib/types";
import { useWorkspaceSelect } from "../context";
import { talkTargets } from "../pushToTalk";
import { reachesListener } from "./airState";
import { dropMicrophone, publishMicrophone } from "./microphones";
import { useMicrophone } from "./useMicrophone";

/** Captures each microphone node once, whichever of its faces are on screen. */
export function MicrophoneOwners() {
  const workspace = useWorkspaceSelect((held) => held.id);
  const nodes = useWorkspaceSelect((held) => held.graph.nodes.filter(isMicrophone));
  if (!useCanEdit()) {
    return null;
  }
  return nodes.map((node) => <MicrophoneOwner key={`${workspace}:${node.id}`} node={node} />);
}

function isMicrophone(node: PatchNode): node is PatchNodeOf<"microphone"> {
  return node.kind === "microphone";
}

function MicrophoneOwner({ node }: { node: PatchNodeOf<"microphone"> }) {
  const { id, data } = node;
  const held = useWorkspaceSelect(
    (workspace) =>
      workspace.talking && talkTargets(workspace.graph, workspace.selected).includes(id),
  );
  const heard = useWorkspaceSelect((workspace) =>
    reachesListener(workspace.resolved, workspace.graph.nodes, workspace.deviceSets, id),
  );
  const socket = useWorkspaceSelect((workspace) => workspace.socket);
  const microphone = useMicrophone(id, socket, {
    input: data.input ?? null,
    send: data.send,
    heard,
    held,
  });
  useLayoutEffect(() => publishMicrophone(id, microphone), [id, microphone]);
  useLayoutEffect(() => () => dropMicrophone(id), [id]);
  return null;
}

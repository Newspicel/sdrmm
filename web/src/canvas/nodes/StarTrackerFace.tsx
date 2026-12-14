import { useStarTrackerStore } from "../../lib/sky";
import type { Field, PatchNode } from "../../lib/types";
import { NodeForm, StatusGrid } from "./NodeForm";
import { FaceBody, FaceStanding, NodeShell } from "./NodeShell";
import { useUnwired, type Want } from "./needs";
import { SkyDome } from "./SkyDome";

const NO_READOUTS: readonly Field[] = [];
const WANTS: readonly Want[] = [{ port: "position" }, { port: "control", out: true }];

export function StarTrackerFace({ node }: { node: PatchNode }) {
  const status = useStarTrackerStore((store) => store.byNode[node.id]);
  const unwired = useUnwired(node.id, WANTS);
  if (node.kind !== "star_tracker") {
    return null;
  }
  return (
    <NodeShell
      node={node}
      title="Star tracker"
      category="tool"
      live={(status?.driving ?? []).length > 0}
    >
      <FaceBody>
        <div className="flex shrink-0 justify-center border-b border-line p-2">
          <SkyDome
            look={status?.pointing ?? null}
            dot="Where the target is now"
            visible={status?.visible === true}
          />
        </div>
        <NodeForm node={node} />
        <StatusGrid readouts={status?.readouts ?? NO_READOUTS} />
        <FaceStanding unwired={unwired} error={status?.error} waiting={status?.waiting} />
      </FaceBody>
    </NodeShell>
  );
}

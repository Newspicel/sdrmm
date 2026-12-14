import { useMutation } from "@tanstack/react-query";
import { Button } from "../../components/BaseControls";
import { FACE_BTN_WARN } from "../../components/controls";
import { FaceFault } from "../../components/face/Fault";
import { Readout, Readouts } from "../../components/face/Readouts";
import { nodeAction } from "../../lib/api";
import type { PatchNode, TransmitArrayParams } from "../../lib/types";
import { useWorkspaceSelect, type Workspace } from "../context";
import { Inspect, InspectSection } from "../inspector";
import { ArrayGeometryEditor } from "./ArrayGeometryEditor";
import { NodeForm, nodeSettings, useSettingsCommit } from "./NodeForm";
import { FaceBody, FaceFooter, NodeShell } from "./NodeShell";
import {
  antennasOf,
  arrayFrequencyOf,
  beamOf,
  CALIBRATE_TITLE,
  calText,
  canCalibrate,
  probeWired,
  transmitArrayStatusOf,
} from "./transmitArray";
import { BeamPattern } from "./views/BeamPattern";

export function TransmitArrayFace({ node }: { node: PatchNode }) {
  const { status, antennas, probed, frequency, settings } = useWorkspaceSelect((workspace) =>
    arrayView(workspace, node),
  );
  const commit = useSettingsCommit(node);
  const act = useMutation({
    mutationFn: () => nodeAction(node.id, { action: "transmit_array", with: { do: "calibrate" } }),
  });
  if (node.kind !== "transmit_array") {
    return null;
  }
  const steer = status?.beam.steer_deg ?? null;
  return (
    <NodeShell node={node} title="Transmit array" category="tool" live={status !== null}>
      <FaceBody>
        <BeamPattern
          view={beamOf(status, antennas, settings?.nulls_deg ?? [])}
          dim={status === null}
        />
        <Readouts columns={2}>
          <Readout label="Beam" title="Where the beam points, from forward">
            {steer === null ? null : `${steer.toFixed(1)}°`}
          </Readout>
          <Readout label="Cal" title="Antenna chains: measured on the probe, or the trim alone">
            {calText(status)}
          </Readout>
        </Readouts>
        {status?.error != null && <FaceFault message={status.error} />}
      </FaceBody>
      <NodeForm node={node} lanes={antennas} />
      {settings !== null && (
        <Inspect node={node.id}>
          <InspectSection label="Geometry">
            <ArrayGeometryEditor
              geometry={settings.geometry}
              lanes={antennas}
              azimuthDeg={settings.forward_deg}
              centerHz={frequency}
              onChange={(geometry) => commit({ ...settings, geometry })}
            />
          </InspectSection>
        </Inspect>
      )}
      <FaceFooter>
        <Button
          type="button"
          className={FACE_BTN_WARN}
          title={CALIBRATE_TITLE}
          disabled={act.isPending || !canCalibrate(status, probed)}
          onClick={() => act.mutate()}
        >
          Calibrate
        </Button>
      </FaceFooter>
    </NodeShell>
  );
}

/** What the face shows of the array and the transmitter that sends through it. */
function arrayView(workspace: Workspace, node: PatchNode) {
  const status = transmitArrayStatusOf(workspace.deviceSets, node.id);
  return {
    status,
    antennas: status?.lanes.length ?? antennasOf(workspace.resolved, node.id),
    probed: probeWired(workspace.resolved, node.id),
    frequency: arrayFrequencyOf(workspace.deviceSets, node.id),
    settings: nodeSettings(workspace.context.catalog, node) as TransmitArrayParams | null,
  };
}

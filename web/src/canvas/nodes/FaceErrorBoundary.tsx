import { Component, type ErrorInfo, type ReactNode } from "react";
import { Button } from "../../components/BaseControls";
import { FACE_BTN } from "../../components/controls";
import { FaceFault } from "../../components/face/Fault";
import { describeError, recordEvent } from "../../lib/diagnostics";
import { useT } from "../../lib/i18n/translate";
import type { PatchNode } from "../../lib/types";
import { useWorkspaceSelect } from "../context";
import { FaceBody, FaceFooter, NodeShell } from "./NodeShell";

interface Props {
  node: PatchNode;
  children: ReactNode;
}

interface State {
  error: Error | null;
}

/** Keeps a broken face inside its own NodeShell so its ports and wires stay attached. */
export class FaceErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    recordEvent("error", "face", `${this.props.node.id}: ${describeError(error)}`);
    if (info.componentStack) {
      recordEvent("error", "face", info.componentStack);
    }
  }

  render() {
    const { error } = this.state;
    if (error === null) {
      return this.props.children;
    }
    return (
      <BrokenFace
        node={this.props.node}
        error={error}
        onRetry={() => this.setState({ error: null })}
      />
    );
  }
}

function BrokenFace({
  node,
  error,
  onRetry,
}: {
  node: PatchNode;
  error: Error;
  onRetry: () => void;
}) {
  const t = useT();
  const entry = useWorkspaceSelect((workspace) =>
    workspace.context.catalog.nodes.find((item) => item.kind === node.kind),
  );
  return (
    <NodeShell node={node} title={entry?.name ?? node.kind} category={entry?.category ?? "tool"}>
      <FaceBody>
        <FaceFault message={t("face.failed")} detail={error.message} />
      </FaceBody>
      <FaceFooter>
        <Button type="button" className={FACE_BTN} onClick={onRetry}>
          {t("face.retry")}
        </Button>
      </FaceFooter>
    </NodeShell>
  );
}

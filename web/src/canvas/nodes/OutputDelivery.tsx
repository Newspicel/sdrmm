import { useEffect, useState } from "react";
import { FaceFault } from "../../components/face/Fault";
import { FaceStats, Stat } from "../../components/face/Stats";
import { formatCount } from "../../components/format";
import type { ServerEvent } from "../../lib/types";
import { useWorkspaceSelect } from "../context";
import { FaceFooter } from "./NodeShell";

export type DeliveryStatus = Extract<ServerEvent, { type: "EventOutputStatus" }>["data"];

export function OutputDelivery({ node }: { node: string }) {
  const socket = useWorkspaceSelect((workspace) => workspace.socket);
  const [status, setStatus] = useState<DeliveryStatus | null>(null);
  useEffect(() => {
    const offEvent = socket.on("event", (event: ServerEvent) => {
      if (event.type === "EventOutputStatus" && event.data.node === node) setStatus(event.data);
    });
    const offStatus = socket.on("status", () => setStatus(null));
    return () => {
      offEvent();
      offStatus();
    };
  }, [socket, node]);
  return <DeliveryReadout status={status} />;
}

export function DeliveryReadout({ status }: { status: DeliveryStatus | null }) {
  const failed = status?.failed ?? 0;
  return (
    <>
      {status?.error ? <FaceFault message="Delivery failed" detail={status.error} /> : null}
      <FaceFooter>
        <FaceStats>
          <Stat label="Sent" title="Events delivered">
            {formatCount(status?.delivered ?? 0)}
          </Stat>
          <Stat label="Failed" title="Events not delivered" tone={failed > 0 ? "warn" : undefined}>
            {formatCount(failed)}
          </Stat>
        </FaceStats>
      </FaceFooter>
    </>
  );
}

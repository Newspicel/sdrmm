import { threadFaults, usePipelineHealth } from "../lib/pipeline";

export function ThreadFaults() {
  const detail = threadFaults(usePipelineHealth((state) => state.health));
  if (detail === null) {
    return null;
  }
  return (
    <span role="alert" title={detail} className="px-1 font-mono text-2xs text-danger">
      Fault
    </span>
  );
}

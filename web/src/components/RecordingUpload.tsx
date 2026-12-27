import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { checkUpload, UPLOAD_ACCEPT, UPLOAD_SAID } from "../canvas/nodes/recordingNode";
import { RECORDINGS_KEY, STATE_KEY, uploadRecording } from "../lib/api";
import { pushToast } from "../lib/toasts";
import type { RecordingInfo } from "../lib/types";
import { FilePickButton } from "./FilePickButton";

const TITLE =
  "Add a SigMF recording from this computer: a .sigmf archive, or a .sigmf-meta and .sigmf-data pair";

export function RecordingUpload({
  compact = false,
  onUploaded,
}: {
  compact?: boolean;
  onUploaded?: (recording: RecordingInfo) => void;
}) {
  const queryClient = useQueryClient();
  const [said, setSaid] = useState<string | null>(null);

  const report = (message: string): void => {
    if (compact) {
      pushToast(message);
    } else {
      setSaid(message);
    }
  };

  const send = useMutation({
    meta: { errors: compact ? "toast" : "inline" },
    mutationFn: uploadRecording,
    onSuccess: (recording) => {
      setSaid(null);
      void queryClient.invalidateQueries({ queryKey: RECORDINGS_KEY });
      void queryClient.invalidateQueries({ queryKey: STATE_KEY });
      onUploaded?.(recording);
    },
  });
  const shown = said ?? send.error?.message ?? null;

  const offer = (files: readonly File[]): void => {
    const problem = checkUpload(files.map((file) => file.name));
    if (problem === null) {
      setSaid(null);
      send.mutate(files);
    } else {
      report(UPLOAD_SAID[problem]);
    }
  };

  const control = (
    <FilePickButton
      label="Upload SigMF"
      title={TITLE}
      accept={UPLOAD_ACCEPT}
      multiple
      compact={compact}
      pending={send.isPending}
      onPick={offer}
    />
  );

  if (compact) {
    return control;
  }

  return (
    <div className="flex flex-col gap-1">
      {control}
      {shown !== null && (
        <p role="alert" className="font-mono text-2xs text-danger">
          {shown}
        </p>
      )}
    </div>
  );
}

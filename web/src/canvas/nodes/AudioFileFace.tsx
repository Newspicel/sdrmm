import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { FilePickButton } from "../../components/FilePickButton";
import { Chips, ChoiceChip } from "../../components/face/Chips";
import { FaceFault } from "../../components/face/Fault";
import { Transport } from "../../components/PlaybackTransport";
import { AUDIO_RECORDINGS_KEY, audioRecordingsQuery, uploadAudioRecording } from "../../lib/api";
import { useAudioFileStore } from "../../lib/audioFile";
import type { PatchNode, PatchNodeOf, PlaybackStatus } from "../../lib/types";
import { useWorkspaceNow } from "../context";
import { patchNode } from "../graph";
import { fileChoices, NO_FILE, withAudioFile } from "./audioFileNode";
import { FaceBody, NodeShell } from "./NodeShell";

const ACCEPT = ".wav,.mp3,.flac,audio/wav,audio/mpeg,audio/flac";
const UNLOADED: PlaybackStatus = { position_samples: 0, total_samples: 0, paused: true };
const LOOP = [
  { value: "off", label: "Off" },
  { value: "on", label: "On" },
] as const;

export function AudioFileFace({ node }: { node: PatchNode }) {
  return node.kind === "audio_file" ? <AudioFileNodeFace node={node} /> : null;
}

function AudioFileNodeFace({ node }: { node: PatchNodeOf<"audio_file"> }) {
  const now = useWorkspaceNow();
  const queryClient = useQueryClient();
  const library = useQuery(audioRecordingsQuery());
  const status = useAudioFileStore((store) => store.byNode[node.id]);
  const file = node.data.file ?? null;
  const looping = node.data.looping ?? false;
  const edit = (next: Partial<PatchNodeOf<"audio_file">["data"]>): void =>
    now().edit((snapshot) => ({
      ...snapshot,
      graph: patchNode(snapshot.graph, node.id, (current) => withAudioFile(current, next)),
    }));
  const upload = useMutation({
    meta: { errors: "toast" },
    mutationFn: uploadAudioRecording,
    onSuccess: (added) => {
      void queryClient.invalidateQueries({ queryKey: AUDIO_RECORDINGS_KEY });
      edit({ file: added.file });
    },
  });
  const error = status?.error ?? null;

  return (
    <NodeShell node={node} title="Audio file" category="source">
      <FaceBody>
        <Transport
          node={node.id}
          status={status?.playback ?? UNLOADED}
          sampleRate={status?.sample_rate ?? 0}
          looping={looping}
          disabled={file === null}
        />
        <div className="flex items-start gap-1 pr-2">
          <Chips className="min-w-0 flex-1">
            <ChoiceChip
              label="File"
              value={file ?? NO_FILE}
              options={fileChoices(library.data?.recordings ?? null, file)}
              title="The file of the audio library it plays"
              quiet={file === null}
              onChange={(next) => edit({ file: next === NO_FILE ? null : next })}
            />
            <ChoiceChip
              label="Loop"
              value={looping ? "on" : "off"}
              options={LOOP}
              title="Starts over at the end"
              quiet={!looping}
              onChange={(next) => edit({ looping: next === "on" })}
            />
          </Chips>
          <div className="flex shrink-0 pt-1">
            <FilePickButton
              label="Upload audio"
              title="Add a WAV, MP3 or FLAC file from this computer"
              accept={ACCEPT}
              compact
              pending={upload.isPending}
              onPick={([picked]) => {
                if (picked !== undefined) {
                  upload.mutate(picked);
                }
              }}
            />
          </div>
        </div>
        {error !== null && <FaceFault message={error} />}
      </FaceBody>
    </NodeShell>
  );
}

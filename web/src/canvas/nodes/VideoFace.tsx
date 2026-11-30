import { useState } from "react";
import { FaceStats, Stat } from "../../components/face/Stats";
import {
  IdleVideo,
  useVideoDrops,
  type VideoSignal,
  VideoView,
  videoSignalText,
} from "../../components/VideoView";
import { capturedImageUrl } from "../../lib/api";
import { useInputs } from "../../lib/resolved";
import { useSinkFeed } from "../../lib/sinks";
import type { CapturedImage, PatchNode } from "../../lib/types";
import type { VideoInput } from "../../lib/video";
import { FaceBody, FaceFooter, NodeShell } from "./NodeShell";
import { inputKey, useInputName } from "./sinkInputs";

export function VideoFace({ node }: { node: PatchNode }) {
  const inputs = useInputs(node.id, "video");
  const nameOf = useInputName();
  const [signals, setSignals] = useState<Readonly<Record<string, VideoSignal | null>>>({});
  const { pictures } = useSinkFeed(node.id);
  return (
    <NodeShell node={node} title="Video" category="output">
      <FaceBody>
        {inputs.length === 0 ? (
          <IdleVideo />
        ) : (
          inputs.map((input) => (
            <VideoView
              key={inputKey(input)}
              scope={{ node: node.id, port: "video", source: input.source }}
              onSignal={(signal) => setSignals((held) => ({ ...held, [inputKey(input)]: signal }))}
            />
          ))
        )}
        {pictures.length > 0 && <Gallery pictures={pictures} />}
      </FaceBody>
      <FaceFooter>
        <FaceStats>
          {inputs.length === 0 && (
            <Stat label="Picture" title="Decoded picture size and sync">
              –
            </Stat>
          )}
          {inputs.map((input) => {
            const signal = signals[inputKey(input)] ?? null;
            return (
              <Stat
                key={inputKey(input)}
                label={inputs.length > 1 ? nameOf(input) : "Picture"}
                title="Decoded picture size and sync"
                tone={signal?.live === true ? undefined : "warn"}
              >
                {videoSignalText(signal)}
              </Stat>
            );
          })}
          {inputs.map((input) => (
            <DroppedPictures
              key={inputKey(input)}
              scope={{ node: node.id, port: "video", source: input.source }}
            />
          ))}
        </FaceStats>
      </FaceFooter>
    </NodeShell>
  );
}

function DroppedPictures({ scope }: { scope: VideoInput }) {
  const dropped = useVideoDrops(scope);
  if (dropped === 0) {
    return null;
  }
  return (
    <Stat label="Dropped" tone="warn" title="Pictures that arrived faster than this face drew them">
      {dropped}
    </Stat>
  );
}

const GALLERY = 6;

function Gallery({ pictures }: { pictures: readonly CapturedImage[] }) {
  return (
    <div className="grid grid-cols-3 gap-1 border-t border-line p-2">
      {pictures.slice(0, GALLERY).map((picture) => (
        <GalleryItem key={picture.id} picture={picture} />
      ))}
    </div>
  );
}

function GalleryItem({ picture }: { picture: CapturedImage }) {
  const title = `${picture.mode} ${picture.width} × ${picture.height}`;
  if (picture.image == null) {
    return (
      <div className="legend truncate text-2xs text-warn" title={picture.image_error ?? title}>
        {picture.mode}
      </div>
    );
  }
  const url = capturedImageUrl(picture.image.url);
  return (
    <a href={url} target="_blank" rel="noreferrer" title={title}>
      <img src={url} alt={title} className="aspect-4/3 w-full rounded-inset object-cover" />
    </a>
  );
}

import { statusStore } from "./liveStore";
import type { AudioFileStatus } from "./types";

export const useAudioFileStore = statusStore<AudioFileStatus>("audioFile", (event) =>
  event.type === "AudioFileUpdate" ? event.data.status : null,
);

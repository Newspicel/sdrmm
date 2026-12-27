import type { AudioRecordingInfo, PatchNode, PatchNodeOf } from "../../lib/types";

/** No file as a choice; a file always has a name. */
export const NO_FILE = "";

export function withAudioFile(
  node: PatchNode,
  next: Partial<PatchNodeOf<"audio_file">["data"]>,
): PatchNode {
  return node.kind === "audio_file" ? { ...node, data: { ...node.data, ...next } } : node;
}

/** The library newest first, with the picked file kept once it left. */
export function fileChoices(
  library: readonly Pick<AudioRecordingInfo, "file" | "created_at">[] | null,
  file: string | null,
): { value: string; label: string }[] {
  const names = (library ?? [])
    .toSorted((a, b) => b.created_at.localeCompare(a.created_at))
    .map((recording) => recording.file);
  const choices = [
    { value: NO_FILE, label: "None" },
    ...names.map((name) => ({ value: name, label: name })),
  ];
  if (file !== null && !names.includes(file)) {
    choices.push({ value: file, label: library === null ? file : `${file} (missing)` });
  }
  return choices;
}

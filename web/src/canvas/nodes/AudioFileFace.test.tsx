import { beforeEach, describe, expect, it } from "vitest";
import { useAudioFileStore } from "../../lib/audioFile";
import type { PatchNode } from "../../lib/types";
import { renderFace } from "../../test/faceHarness";
import { AudioFileFace } from "./AudioFileFace";
import { fileChoices } from "./audioFileNode";

function player(file: string | null): PatchNode {
  return {
    id: "player",
    kind: "audio_file",
    position: { x: 0, y: 0 },
    data: { file, looping: false, audio: {} },
  };
}

function render(node: PatchNode): string {
  return renderFace(AudioFileFace, node, { graph: { nodes: [node], edges: [] }, resolved: null });
}

beforeEach(() => {
  useAudioFileStore.getState().reset();
});

describe("AudioFileFace", () => {
  it("keeps its transport at zero with no file", () => {
    const html = render(player(null));
    expect(html).toContain("0:00 / 0:00");
    expect(html).toMatch(
      /<button[^>]*disabled[^>]*aria-label="Play"|aria-label="Play"[^>]*disabled/,
    );
    expect(html).toContain('aria-label="Upload audio"');
  });

  it("shows where the server plays the file", () => {
    useAudioFileStore.getState().put({
      node: "player",
      playback: { position_samples: 96_000, total_samples: 480_000, paused: true },
      sample_rate: 48_000,
    });
    expect(render(player("tone.wav"))).toContain("0:02 / 0:10");
  });

  it("says why a file does not play", () => {
    useAudioFileStore.getState().put({
      node: "player",
      sample_rate: 0,
      error: "tone.wav is not in the library",
    });
    expect(render(player("tone.wav"))).toContain("tone.wav is not in the library");
  });
});

describe("fileChoices", () => {
  const library = [
    { file: "old.wav", created_at: "2026-01-01T00:00:00Z" },
    { file: "new.wav", created_at: "2026-02-01T00:00:00Z" },
  ];

  it("offers the newest file first", () => {
    const labels = fileChoices(library, null).map((choice) => choice.label);
    expect(labels).toEqual(["None", "new.wav", "old.wav"]);
  });

  it("keeps a picked file that left, and says so once the library is read", () => {
    expect(fileChoices(library, "gone.wav").at(-1)?.label).toBe("gone.wav (missing)");
    expect(fileChoices(null, "gone.wav").at(-1)?.label).toBe("gone.wav");
  });
});

import { describe, expect, it } from "vitest";
import type { PatchNode, SendMode } from "../../lib/types";
import { renderFace } from "../../test/faceHarness";
import { MicrophoneFace } from "./MicrophoneFace";
import { dropMicrophone, microphoneOf, publishMicrophone } from "./microphones";

function microphone(send: SendMode): PatchNode {
  return {
    id: "mic",
    kind: "microphone",
    position: { x: 0, y: 0 },
    data: { send, threshold_db: -35, hang_ms: 600 },
  };
}

function render(node: PatchNode): string {
  return renderFace(MicrophoneFace, node, {
    graph: { nodes: [node], edges: [] },
    resolved: null,
    inspected: true,
  });
}

describe("MicrophoneFace", () => {
  it("picks how it sends from a dropdown, with no voice key switch", () => {
    const html = render(microphone("voice_activity"));
    expect(html).toContain('aria-label="Microphone: when audio is sent"');
    expect(html).toContain(">Voice activity<");
    expect(html).toContain('aria-label="Microphone voice level"');
    expect(html).not.toContain("VOX");
    expect(html).toContain(">System<");
  });

  it("says on the face that the microphone failed, and why in the title", () => {
    publishMicrophone("mic", { ...microphoneOf("mic"), error: "The microphone was unplugged" });
    const html = render(microphone("continuous"));
    dropMicrophone("mic");
    expect(html).toContain(">failed<");
    expect(html).toContain('title="The microphone was unplugged"');
    expect(render(microphone("continuous"))).not.toContain(">failed<");
  });

  it("holds the talk key back while nothing hears it", () => {
    const html = render(microphone("push_to_talk"));
    expect(html).toContain('title="Nothing hears it"');
    expect(html).toMatch(/<button[^>]*disabled[^>]*>Talk</);
  });
});

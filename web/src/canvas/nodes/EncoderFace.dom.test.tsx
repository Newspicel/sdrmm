import { ReactFlowProvider } from "@xyflow/react";
import { useState } from "react";
import { beforeEach, describe, expect, it } from "vitest";
import { useMessageDrafts } from "../../lib/messageDrafts";
import { useRefusalStore } from "../../lib/refusals";
import { EMPTY_SINK, useSinkStore } from "../../lib/sinks";
import type { DecodedRecord, EncoderDescriptor, PatchNode } from "../../lib/types";
import { button, click, render, type, update, waitFor, withQueries } from "../../test/dom";
import { stubWorkspace } from "../../test/faceHarness";
import { deferred, fakeServer } from "../../test/fakeServer";
import { WorkspaceProvider } from "../context";
import { InlineInspector, NoInspect } from "../inspector";
import { EncoderFace } from "./EncoderFace";
import { PanelSurface } from "./NodeShell";

const TONE: EncoderDescriptor = {
  type_id: "tone",
  name: "Tone",
  rate_hz: 48_000,
  bandwidth_hz: 12_500,
  input: "message",
  settings: [],
  message: [{ key: "text", label: "Text", control: { type: "text" }, fallback: "" }],
  defaults: {},
};

const TALKER: EncoderDescriptor = { ...TONE, answers: ["ft8"] };

const NODE = {
  id: "tx",
  kind: "encoder",
  position: { x: 0, y: 0 },
  data: { encoder_type: "tone" },
} as PatchNode;

const SEND = "POST /api/workspaces/active/nodes/tx/actions";

function Scene({ encoder = TONE }: { encoder?: EncoderDescriptor }) {
  const [foot, setFoot] = useState<HTMLElement | null>(null);
  return (
    <ReactFlowProvider>
      <WorkspaceProvider
        value={{
          ...stubWorkspace({
            graph: { nodes: [NODE], edges: [] },
            resolved: null,
            encoderTypes: [encoder],
          }),
          inspected: NODE.id,
        }}
      >
        <InlineInspector>
          <PanelSurface foot={null}>
            <EncoderFace node={NODE} />
          </PanelSurface>
          <PanelSurface foot={foot}>
            <NoInspect>
              <EncoderFace node={NODE} />
            </NoInspect>
          </PanelSurface>
        </InlineInspector>
        <div ref={setFoot} />
      </WorkspaceProvider>
    </ReactFlowProvider>
  );
}

beforeEach(() => {
  useMessageDrafts.getState().reset();
  useSinkStore.getState().reset();
  useRefusalStore.getState().reset();
});

function decode(summary: string, kind = "ft8"): DecodedRecord {
  return {
    origin: { node: "ear", transmission: 0 },
    device_set: 1,
    channel: 1,
    at: "2026-11-07T15:00:15Z",
    freq_hz: 14_074_000,
    event: { kind, data: { text: summary } },
    view: { summary },
  };
}

function hear(...records: DecodedRecord[]) {
  useSinkStore.setState({ sinks: { tx: { ...EMPTY_SINK, records } } });
}

const LIST = 'ul[aria-label="Decodes to answer"]';

function firstList(container: HTMLElement): HTMLElement {
  const list = container.querySelector<HTMLElement>(LIST);
  if (list === null) {
    throw new Error("the face shows no decodes");
  }
  return list;
}

const said = (text: string) => ({ result: "answered", with: { message: { text } } });

const draftNow = () => useMessageDrafts.getState().byNode.tx;

const bodies = async (server: ReturnType<typeof fakeServer>) =>
  Promise.all(server.requests(SEND).map((request) => request.json()));

describe("EncoderFace beside its panel copy", () => {
  it("sends the message typed on the other face", async () => {
    const server = fakeServer({ [SEND]: () => ({ result: "sent" }) });
    const { container } = await render(withQueries(<Scene />));
    const field = container.querySelector("input");
    if (field === null) {
      throw new Error("the message has no text field");
    }
    field.focus();
    await type(field, "hello");
    await update(() => field.blur());
    await click(button(container, "Send"));
    await waitFor(() => expect(server.calls(SEND)).toBe(1));
    expect(await server.requests(SEND)[0]?.json()).toEqual({
      action: "send",
      with: { message: { text: "hello" } },
    });
  });
});

describe("EncoderFace answering decodes", () => {
  it("fills in the reply on both faces and sends nothing", async () => {
    const cq = decode("CQ W9XYZ EN37");
    hear(cq, decode("CQ G4ABC IO91", "ft4"));
    const server = fakeServer({
      [SEND]: () => ({ result: "answered", with: { message: { text: "W9XYZ K1ABC FN42" } } }),
    });
    const { container } = await render(withQueries(<Scene encoder={TALKER} />));
    const lists = container.querySelectorAll(LIST);
    expect([...lists].map((list) => list.textContent)).toEqual(["CQ W9XYZ EN37", "CQ W9XYZ EN37"]);
    await click(button(firstList(container), "CQ W9XYZ EN37"));
    await waitFor(() => expect(draftNow()).toEqual({ text: "W9XYZ K1ABC FN42" }));
    const chips = [...container.querySelectorAll('button[aria-label="Text"]')];
    expect(chips.map((chip) => chip.textContent)).toEqual([
      "TextW9XYZ K1ABC FN42",
      "TextW9XYZ K1ABC FN42",
    ]);
    expect(container.querySelector("input")?.value).toBe("W9XYZ K1ABC FN42");
    expect(await bodies(server)).toEqual([{ action: "answer", with: cq }]);
  });

  it("drops the old message while the reply is pending and after a refusal", async () => {
    hear(decode("TNX BOB"));
    useMessageDrafts.getState().draft("tx", { text: "old" });
    const reply = deferred<Response>();
    fakeServer({ [SEND]: () => reply.promise });
    const { container } = await render(withQueries(<Scene encoder={TALKER} />));
    await click(button(firstList(container), "TNX BOB"));
    expect(draftNow()).toEqual({});
    const refusal = { error: "bad_request", detail: "no standard reply" };
    await update(() => reply.resolve(Response.json(refusal, { status: 400 })));
    await waitFor(() => expect(useRefusalStore.getState().byNode.tx).toHaveLength(1));
    expect(draftNow()).toEqual({});
  });

  it("ignores a late answer to an earlier pick", async () => {
    hear(decode("CQ W9XYZ EN37"), decode("CQ G4ABC IO91"));
    const replies = [deferred<unknown>(), deferred<unknown>()];
    let asked = 0;
    const server = fakeServer({ [SEND]: () => replies[asked++]?.promise });
    const { container } = await render(withQueries(<Scene encoder={TALKER} />));
    await click(button(firstList(container), "CQ W9XYZ EN37"));
    await click(button(firstList(container), "CQ G4ABC IO91"));
    await waitFor(() => expect(server.calls(SEND)).toBe(2));
    await update(() => replies[1]?.resolve(said("second")));
    await waitFor(() => expect(draftNow()).toEqual({ text: "second" }));
    await update(() => replies[0]?.resolve(said("first")));
    await update(() => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(draftNow()).toEqual({ text: "second" });
  });

  it("keeps what was typed while the reply was on its way", async () => {
    hear(decode("CQ W9XYZ EN37"));
    const reply = deferred<unknown>();
    const server = fakeServer({ [SEND]: () => reply.promise });
    const { container } = await render(withQueries(<Scene encoder={TALKER} />));
    await click(button(firstList(container), "CQ W9XYZ EN37"));
    await waitFor(() => expect(server.calls(SEND)).toBe(1));
    await update(() => useMessageDrafts.getState().draft("tx", { text: "typed" }));
    await update(() => reply.resolve({ result: "answered", with: { message: { text: "late" } } }));
    await update(() => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(draftNow()).toEqual({ text: "typed" });
  });

  it("leaves the message empty when nothing is left to say", async () => {
    hear(decode("K1ABC W9XYZ 73"));
    useMessageDrafts.getState().draft("tx", { text: "old" });
    const server = fakeServer({ [SEND]: () => ({ result: "answered", with: {} }) });
    const { container } = await render(withQueries(<Scene encoder={TALKER} />));
    await click(button(firstList(container), "K1ABC W9XYZ 73"));
    await waitFor(() => expect(server.calls(SEND)).toBe(1));
    await update(() => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(draftNow()).toEqual({});
  });

  it("lists nothing for an encoder that answers no decodes", async () => {
    hear(decode("CQ W9XYZ EN37"));
    fakeServer({});
    const { container } = await render(withQueries(<Scene />));
    expect(container.querySelector("ul")).toBeNull();
  });
});

import { ReactFlowProvider } from "@xyflow/react";
import { useState } from "react";
import { describe, expect, it } from "vitest";
import type { EventOutputTarget, PatchGraph, PatchNode } from "../../lib/types";
import { CATALOG } from "../../test/catalog";
import { click, render, waitFor, withQueries } from "../../test/dom";
import { stubWorkspace } from "../../test/faceHarness";
import { fakeServer } from "../../test/fakeServer";
import { resolvedNodeOf, resolvedPatch, resolvedPort } from "../../test/resolved";
import { WorkspaceProvider } from "../context";
import { InlineInspector } from "../inspector";
import { EventOutputFace } from "./EventOutputFace";

const FEEDS = [
  { format: "one", name: "First", default_address: "127.0.0.1:1", kinds: ["probe_one"] },
  { format: "two", name: "Second", default_address: "127.0.0.1:2", kinds: ["probe_two"] },
];

const RESOLVED = resolvedPatch([
  resolvedNodeOf("out", "event_output", [
    resolvedPort(
      { name: "events", port_type: "events", direction: "in" },
      {
        feeds: [
          {
            port: "events",
            source: "source",
            payload: { type: "events", kinds: ["probe_two"] },
          },
        ],
      },
    ),
  ]),
]);

function targetOf(graph: PatchGraph): EventOutputTarget {
  const [node] = graph.nodes;
  if (node?.kind !== "event_output") {
    throw new Error("the output is gone");
  }
  return node.data.target;
}

function Scene({ onGraph }: { onGraph: (graph: PatchGraph) => void }) {
  const [graph, setGraph] = useState<PatchGraph>({
    nodes: [
      {
        id: "out",
        kind: "event_output",
        data: { target: { service: "csv", file: "events" } },
        position: { x: 0, y: 0 },
      },
    ],
    edges: [],
  });
  const workspace = stubWorkspace({
    graph,
    resolved: RESOLVED,
    catalog: { ...CATALOG, feeds: FEEDS },
  });
  return (
    <ReactFlowProvider>
      <WorkspaceProvider
        value={{
          ...workspace,
          inspected: "out",
          edit: (change) => {
            const next = change({ version: 1, graph }).graph;
            onGraph(next);
            setGraph(next);
          },
        }}
      >
        <InlineInspector>
          <EventOutputFace node={graph.nodes[0] as PatchNode} />
        </InlineInspector>
      </WorkspaceProvider>
    </ReactFlowProvider>
  );
}

async function optionsOf(container: HTMLElement, label: string): Promise<HTMLElement[]> {
  const closing = new Set(document.querySelectorAll('[role="option"]'));
  const opened = () =>
    [...document.querySelectorAll<HTMLElement>('[role="option"]')].filter(
      (option) => !closing.has(option),
    );
  await click(container.querySelector(`[aria-label="${label}"]`) as HTMLElement);
  await waitFor(() => expect(opened()).not.toHaveLength(0));
  return opened();
}

describe("EventOutputFace feeds", () => {
  it("starts a feed in the format its source fits and offers no other", async () => {
    fakeServer({
      "GET /api/about": () => ({ notify: false }),
      "GET /api/accounts": () => ({ accounts: [] }),
    });
    const graphs: PatchGraph[] = [];
    const { container } = await render(
      withQueries(<Scene onGraph={(next) => graphs.push(next)} />),
    );
    const services = await optionsOf(container, "Output service");
    await click(services.find((option) => option.textContent === "Feed") as HTMLElement);
    await waitFor(() => expect(graphs).toHaveLength(1));
    expect(targetOf(graphs[0] as PatchGraph)).toMatchObject({
      service: "feed",
      format: "two",
      address: "127.0.0.1:2",
    });
    const formats = await optionsOf(container, "Feed format");
    expect(formats.map((option) => option.textContent)).toEqual(["Second"]);
  });
});

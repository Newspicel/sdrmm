import { describe, expect, it, vi } from "vitest";
import type { CpsLibraryResponse, GroupRadioState, RadioModelDescriptor } from "../../lib/types";
import { button, click, input, render, type, waitFor, withQueries } from "../../test/dom";
import { fakeServer } from "../../test/fakeServer";
import { GroupPanel } from "./GroupPanel";

const CREATED = "2026-12-29T00:00:00Z";
const MODEL = { id: "radtel-rt4d", manufacturer: "Radtel", model: "RT-4D" } as RadioModelDescriptor;
const FAILURES = { mutationKey: ["cps-action"], meta: { errors: "inline" as const } };

function library(states: GroupRadioState[]): CpsLibraryResponse {
  return {
    codeplugs: [],
    users: states.map((_, at) => ({
      id: at + 1,
      name: `Person ${at + 1}`,
      dmr_id: 1001 + at,
      created_at: CREATED,
    })),
    devices: states.map((_, at) => ({
      id: at + 11,
      name: `Radio ${at + 1}`,
      model_id: MODEL.id,
      owner_id: at + 1,
      created_at: CREATED,
    })),
    groups: [
      {
        id: 5,
        name: "Team",
        codeplug_id: 7,
        created_at: CREATED,
        radios: states.map((state, at) => ({ device_id: at + 11, state })),
      },
    ],
  };
}

async function show(states: GroupRadioState[], port: string, onChanged = vi.fn()) {
  const panel = await render(
    withQueries(
      <GroupPanel
        groupId={5}
        library={library(states)}
        models={[MODEL]}
        port={port}
        busy={false}
        job={null}
        failures={FAILURES}
        onChanged={onChanged}
      />,
    ),
  );
  return panel.container;
}

function writeButtons(container: HTMLElement): HTMLButtonElement[] {
  return [...container.querySelectorAll("button")].filter((entry) => entry.textContent === "Write");
}

describe("GroupPanel", () => {
  it("shows every radio's state and lets only the ready ones be written", async () => {
    const container = await show(["current", "behind", "same_dmr_id"], "/dev/cu.usb");
    expect(container.textContent).toContain("1 of 3 up to date");
    expect(container.textContent).toContain("Out of date");
    expect(container.textContent).toContain("DMR ID taken twice");
    expect(writeButtons(container).map((entry) => entry.disabled)).toEqual([false, false, true]);
  });

  it("writes nothing without a port", async () => {
    const container = await show(["new"], "");
    expect(writeButtons(container)[0]?.disabled).toBe(true);
  });

  it("writes one radio as its person", async () => {
    const bodies: unknown[] = [];
    fakeServer({
      "POST /api/cps/groups/5/write": async (request: Request) => {
        bodies.push(await request.json());
        return { id: 1 };
      },
    });
    const onChanged = vi.fn();
    const container = await show(["new"], "/dev/cu.usb", onChanged);
    await click(writeButtons(container)[0] as HTMLButtonElement);
    await click(button(container, "Confirm write"));
    await waitFor(() => expect(onChanged).toHaveBeenCalledOnce());
    expect(bodies).toEqual([{ device_id: 11, port: "/dev/cu.usb", confirm: true }]);
  });

  it("adds a person only with a usable DMR ID", async () => {
    const api = fakeServer({ "POST /api/cps/groups/5/radios": () => ({ id: 12 }) });
    const container = await show([], "");
    await type(input(container, "New person"), "Ann");
    await type(input(container, "New DMR ID"), "99999999");
    expect(button(container, "Add").disabled).toBe(true);
    await type(input(container, "New DMR ID"), "1001");
    await click(button(container, "Add"));
    await waitFor(() => expect(api.calls("POST /api/cps/groups/5/radios")).toBe(1));
  });
});

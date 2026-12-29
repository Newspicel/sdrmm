import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createQueryClient, Root } from "../Root";
import { cleanup, render } from "../test/dom";
import { codeplug, fakeCompute, memoryTables } from "../test/programmer";
import { localFetch } from "./backend";
import { codeplugFile, libraryFile, openFile } from "./files";
import { Jobs } from "./jobs";
import { Library } from "./library";
import { type Local, ProgrammerPage } from "./ProgrammerPage";

const tables = memoryTables();
const library = new Library(tables, fakeCompute);
const jobs = new Jobs(library, vi.fn());

function local(serial: EventTarget | null): Local {
  return {
    serial,
    pickPort: vi.fn(async () => null),
    codeplugFile: (id, keys) => codeplugFile(tables, id, keys),
    libraryFile: () => libraryFile(tables),
    openFile: (text) => openFile(tables, fakeCompute, text),
    busy: () => jobs.busy,
  };
}

const mount = (page: Local) =>
  render(
    <Root client={createQueryClient()}>
      <ProgrammerPage local={page} />
    </Root>,
  );

const button = (container: HTMLElement, label: string) =>
  [...container.querySelectorAll("button")].find((entry) => entry.textContent === label);

describe("ProgrammerPage", () => {
  beforeEach(() => {
    const ports = { list: async () => [] };
    vi.stubGlobal("fetch", localFetch({ compute: fakeCompute, library, jobs, ports }, vi.fn()));
  });
  afterEach(cleanup);

  it("still shows the library where no radio can be reached", async () => {
    await library.addCodeplug({ name: "Club", model_id: "rt4d", codeplug: codeplug() });
    const { container } = await mount(local(null));
    expect(container.textContent).toContain("This browser cannot reach a radio");
    expect(button(container, "Connect radio")?.disabled).toBe(true);
    await vi.waitFor(() => expect(container.textContent).toContain("Club"));
  });

  it("asks the browser for a port", async () => {
    const page = local(new EventTarget());
    const { container } = await mount(page);
    expect(container.textContent).not.toContain("cannot reach a radio");
    await act(async () => button(container, "Connect radio")?.click());
    expect(page.pickPort).toHaveBeenCalledOnce();
  });
});

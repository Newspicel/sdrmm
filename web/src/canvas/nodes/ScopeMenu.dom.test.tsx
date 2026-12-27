import { describe, expect, it, vi } from "vitest";
import { button, click, input, render, type, waitFor, withQueries } from "../../test/dom";
import { fakeServer } from "../../test/fakeServer";
import { ScopeMenu } from "./ScopeMenu";

const SAVE = "POST /api/bookmarks";

describe("ScopeMenu", () => {
  it("marks a frequency into a group", async () => {
    const server = fakeServer({ [SAVE]: () => ({ id: 1 }) });
    const onClose = vi.fn();
    const { container } = await render(
      withQueries(
        <ScopeMenu
          pick={{ hz: 118_100_000, offsetHz: 0 }}
          at={{ x: 0.5, y: 0.5 }}
          draft={{ label: "Tower", mode: "am" }}
          onTune={() => {}}
          onChannel={() => {}}
          onClose={onClose}
        />,
      ),
    );
    await click(button(container, "Mark this frequency…"));
    await type(input(container, "Bookmark group"), " airband ");
    await click(button(container, "Save bookmark"));
    await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
    expect(await server.requests(SAVE)[0]?.json()).toEqual({
      label: "Tower",
      freq_hz: 118_100_000,
      mode: "am",
      group: "airband",
    });
  });
});

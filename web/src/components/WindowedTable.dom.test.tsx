import { useRef } from "react";
import { describe, expect, it } from "vitest";
import { render, update } from "../test/dom";
import { ROW_ESTIMATE_PX } from "./rowWindow";
import { WindowedTable } from "./WindowedTable";

const ROWS = 5000;
const VIEW_PX = 240;
const KEYS = Array.from({ length: ROWS }, (_, i) => `row${i}`);

function Harness({ keys, pinned }: { keys: readonly string[]; pinned: string | null }) {
  const scroller = useRef<HTMLDivElement | null>(null);
  return (
    <div
      ref={(element) => {
        scroller.current = element;
        if (element !== null) {
          Object.defineProperty(element, "clientHeight", { value: VIEW_PX, configurable: true });
        }
      }}
    >
      <WindowedTable
        scroller={scroller}
        keys={keys}
        pinned={pinned}
        columns={1}
        className=""
        head={
          <thead>
            <tr>
              <th>Row</th>
            </tr>
          </thead>
        }
        renderRow={(index) => (
          <tr>
            <td>{keys[index]}</td>
          </tr>
        )}
      />
    </div>
  );
}

function drawn(container: HTMLElement): string[] {
  return [...container.querySelectorAll("tbody[data-row]")].map(
    (body) => body.getAttribute("data-row") ?? "",
  );
}

function gapPx(container: HTMLElement): number {
  return [...container.querySelectorAll<HTMLTableRowElement>("tbody:not([data-row]) tr")].reduce(
    (sum, row) => sum + Number.parseFloat(row.style.height),
    0,
  );
}

describe("WindowedTable", () => {
  it("draws only the rows near the viewport and keeps the full height", async () => {
    const { container } = await render(<Harness keys={KEYS} pinned={null} />);
    const rows = drawn(container);
    expect(rows[0]).toBe("row0");
    expect(rows.length).toBeGreaterThan(VIEW_PX / ROW_ESTIMATE_PX);
    expect(rows.length).toBeLessThan(100);
    expect(gapPx(container) + rows.length * ROW_ESTIMATE_PX).toBe(ROWS * ROW_ESTIMATE_PX);
  });

  it("draws the rows a scroll brings into view", async () => {
    const { container } = await render(<Harness keys={KEYS} pinned={null} />);
    const scroller = container.firstElementChild as HTMLElement;
    await update(() => {
      scroller.scrollTop = 1000 * ROW_ESTIMATE_PX;
      scroller.dispatchEvent(new Event("scroll"));
    });
    const rows = drawn(container);
    expect(rows).toContain("row1000");
    expect(rows).not.toContain("row0");
  });

  it("holds the row in view when new rows land above it", async () => {
    const view = await render(<Harness keys={KEYS} pinned={null} />);
    const scroller = view.container.firstElementChild as HTMLElement;
    await update(() => {
      scroller.scrollTop = 1000 * ROW_ESTIMATE_PX;
      scroller.dispatchEvent(new Event("scroll"));
    });
    await view.rerender(<Harness keys={["new0", "new1", ...KEYS]} pinned={null} />);
    expect(scroller.scrollTop).toBe(1002 * ROW_ESTIMATE_PX);
  });

  it("shows new rows when the reader is at the top", async () => {
    const view = await render(<Harness keys={KEYS} pinned={null} />);
    const scroller = view.container.firstElementChild as HTMLElement;
    await view.rerender(<Harness keys={["new0", ...KEYS]} pinned={null} />);
    expect(scroller.scrollTop).toBe(0);
    expect(drawn(view.container)[0]).toBe("new0");
  });

  it("keeps an opened row drawn far out of view", async () => {
    const { container } = await render(<Harness keys={KEYS} pinned="row4000" />);
    expect(drawn(container)).toContain("row4000");
    expect(drawn(container).length).toBeLessThan(100);
  });
});

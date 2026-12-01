import { describe, expect, it, vi } from "vitest";
import { isControl, keepControlClicks } from "./controlClicks";

function face(): HTMLElement {
  const body = document.createElement("div");
  body.innerHTML =
    "<canvas></canvas><dl><dt>Estimate</dt><dd>–</dd></dl>" +
    '<button type="button"><span>Clear</span></button>' +
    '<div role="combobox">Mode</div><input aria-label="Gain" />';
  return body;
}

function pressOn(target: Element) {
  const stopPropagation = vi.fn();
  keepControlClicks({ target, stopPropagation });
  return stopPropagation;
}

describe("control clicks", () => {
  it("knows a control by what it is or by its role, also from inside it", () => {
    const body = face();
    expect(isControl(body.querySelector("button span"))).toBe(true);
    expect(isControl(body.querySelector('[role="combobox"]'))).toBe(true);
    expect(isControl(body.querySelector("input"))).toBe(true);
    expect(isControl(body.querySelector("canvas"))).toBe(false);
    expect(isControl(body.querySelector("dd"))).toBe(false);
    expect(isControl(null)).toBe(false);
  });

  it("keeps a press on a face's control from reaching the node, and lets the rest through", () => {
    const body = face();
    expect(pressOn(body.querySelector("button span") as Element)).toHaveBeenCalledOnce();
    expect(pressOn(body.querySelector("canvas") as Element)).not.toHaveBeenCalled();
    expect(pressOn(body.querySelector("dd") as Element)).not.toHaveBeenCalled();
  });
});

import { afterEach, describe, expect, it, vi } from "vitest";
import { renderHook } from "../test/dom";
import { type HotkeyActions, useHotkeys } from "./useHotkeys";

function actions(): HotkeyActions {
  return {
    tune: vi.fn(),
    stepBy: vi.fn(),
    focusDial: vi.fn(),
    cycleMode: vi.fn(),
    adjustSquelch: vi.fn(),
    toggleSquelch: vi.fn(),
    selectChannel: vi.fn(),
    selectNode: vi.fn(),
    togglePin: vi.fn(),
    toggleView: vi.fn(),
    toggleFull: vi.fn(),
    undo: vi.fn(),
    redo: vi.fn(),
    showHelp: vi.fn(),
  };
}

function press(
  key: string,
  held: KeyboardEventInit = {},
  target: EventTarget = document.body,
): KeyboardEvent {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...held });
  target.dispatchEvent(event);
  return event;
}

const placed: HTMLElement[] = [];

/** The element marked `data-target` in `html`, placed in the page. */
function inPage(html: string): HTMLElement {
  const host = document.body.appendChild(document.createElement("div"));
  host.innerHTML = html;
  placed.push(host);
  const target = host.querySelector<HTMLElement>("[data-target]");
  if (target === null) {
    throw new Error("the markup marks no target");
  }
  return target;
}

function calls(act: HotkeyActions): number {
  return Object.values(act).reduce((sum, action) => sum + vi.mocked(action).mock.calls.length, 0);
}

afterEach(() => {
  for (const host of placed.splice(0)) {
    host.remove();
  }
});

describe("useHotkeys", () => {
  it("runs the action a key names and keeps the key from the browser", async () => {
    const act = actions();
    await renderHook(useHotkeys, act);
    expect(press("ArrowRight").defaultPrevented).toBe(true);
    press("ArrowLeft", { shiftKey: true });
    press("]");
    press("M", { shiftKey: true });
    press("+", { shiftKey: true });
    press("3");
    press("?", { shiftKey: true });
    expect(vi.mocked(act.tune).mock.calls).toEqual([[1], [-10]]);
    expect(act.stepBy).toHaveBeenCalledExactlyOnceWith(1);
    expect(act.cycleMode).toHaveBeenCalledExactlyOnceWith(-1);
    expect(act.adjustSquelch).toHaveBeenCalledExactlyOnceWith(2);
    expect(act.selectNode).toHaveBeenCalledExactlyOnceWith(2);
    expect(act.showHelp).toHaveBeenCalledOnce();
  });

  it("steps through history on the chord and leaves other chords to the browser", async () => {
    const act = actions();
    await renderHook(useHotkeys, act);
    expect(press("z", { metaKey: true }).defaultPrevented).toBe(true);
    press("Z", { ctrlKey: true, shiftKey: true });
    expect(press("s", { ctrlKey: true }).defaultPrevented).toBe(false);
    expect(press("ArrowRight", { altKey: true }).defaultPrevented).toBe(false);
    expect(press("q").defaultPrevented).toBe(false);
    expect(act.undo).toHaveBeenCalledOnce();
    expect(act.redo).toHaveBeenCalledOnce();
    expect(calls(act)).toBe(2);
  });

  it("leaves a key typed in a field alone", async () => {
    const act = actions();
    await renderHook(useHotkeys, act);
    const fields = [
      "<input data-target />",
      "<textarea data-target></textarea>",
      '<div contenteditable="true" data-target></div>',
      '<div data-hotkeys="off"><span data-target tabindex="0"></span></div>',
    ];
    for (const field of fields) {
      expect(press("s", {}, inPage(field)).defaultPrevented, field).toBe(false);
      expect(press("z", { metaKey: true }, inPage(field)).defaultPrevented, field).toBe(false);
    }
    expect(calls(act)).toBe(0);
  });

  it("leaves a key pressed in a dialog or menu alone", async () => {
    const act = actions();
    await renderHook(useHotkeys, act);
    for (const role of ["dialog", "menu"]) {
      const inside = inPage(
        `<div role="${role}"><button type="button" data-target></button></div>`,
      );
      expect(press("v", {}, inside).defaultPrevented, role).toBe(false);
    }
    press("v", {}, inPage('<button type="button" data-target></button>'));
    expect(act.toggleView).toHaveBeenCalledOnce();
  });

  it("runs the actions of the latest render", async () => {
    const first = actions();
    const next = actions();
    const hook = await renderHook(useHotkeys, first);
    await hook.rerender(next);
    press("p");
    expect(first.togglePin).not.toHaveBeenCalled();
    expect(next.togglePin).toHaveBeenCalledOnce();
  });

  it("stops listening once unmounted", async () => {
    const act = actions();
    const hook = await renderHook(useHotkeys, act);
    await hook.unmount();
    expect(press("p").defaultPrevented).toBe(false);
    expect(calls(act)).toBe(0);
  });
});

import { afterEach, describe, expect, it, vi } from "vitest";
import {
  type NodeHotkeys,
  nodeHotkeys,
  PICK_A_DECODER,
  PICK_A_RADIO,
  permittedHotkeys,
} from "./appHotkeys";
import { type HotkeyActions, onHotkey } from "./canvas/useHotkeys";
import type { ChannelDescriptor, PatchNode } from "./lib/types";

const VOICE: ChannelDescriptor[] = ["low", "high"].map((type_id) => ({
  type_id,
  name: type_id,
  analog_voice: true,
  band: { low_hz: -0.5, high_hz: 0.5 },
  input_rate_hz: 1,
}));

const DEVICE = { id: "dev", kind: "device", data: {}, position: { x: 0, y: 0 } } as PatchNode;
const VOICE_NODE = {
  id: "voice",
  kind: "channel",
  data: { channel_type: "low" },
  position: { x: 0, y: 0 },
} as PatchNode;

function hotkeys(over: Partial<NodeHotkeys>) {
  const calls = {
    tuneNode: vi.fn(),
    applyEdit: vi.fn(),
    retype: vi.fn(async () => {}),
    notify: vi.fn(),
  };
  const actions = nodeHotkeys({
    selectedNode: null,
    selectedHz: null,
    stepHz: 12_500,
    channelTypes: VOICE,
    ...calls,
    ...over,
  });
  return { actions, ...calls };
}

describe("node hotkeys", () => {
  it("do nothing with nothing selected and say why", () => {
    const { actions, tuneNode, applyEdit, retype, notify } = hotkeys({});

    actions.tune(1);
    actions.cycleMode(1);
    actions.adjustSquelch(2);
    actions.toggleSquelch();

    expect(tuneNode).not.toHaveBeenCalled();
    expect(applyEdit).not.toHaveBeenCalled();
    expect(retype).not.toHaveBeenCalled();
    expect(notify.mock.calls).toEqual([
      [PICK_A_RADIO],
      [PICK_A_DECODER],
      [PICK_A_DECODER],
      [PICK_A_DECODER],
    ]);
  });

  it("tune the selected node by steps and leave locks to the server", () => {
    const { actions, tuneNode, notify } = hotkeys({ selectedNode: DEVICE, selectedHz: 100e6 });

    actions.tune(-2);

    expect(tuneNode).toHaveBeenCalledWith("dev", 100e6 - 25_000);
    expect(notify).not.toHaveBeenCalled();
  });

  it("retype the selected decoder through the server", () => {
    const { actions, retype } = hotkeys({ selectedNode: VOICE_NODE, selectedHz: 145e6 });

    actions.cycleMode(1);

    expect(retype).toHaveBeenCalledWith("voice", "high");
  });

  it("squelch only a selected decoder", () => {
    const { actions, applyEdit, notify } = hotkeys({ selectedNode: DEVICE, selectedHz: 1 });
    actions.toggleSquelch();
    expect(applyEdit).not.toHaveBeenCalled();
    expect(notify).toHaveBeenCalledWith(PICK_A_DECODER);

    const decoder = hotkeys({ selectedNode: VOICE_NODE, selectedHz: 1 });
    decoder.actions.toggleSquelch();
    expect(decoder.applyEdit).toHaveBeenCalledWith("voice", expect.any(Function));
  });
});

class FakeElement {
  readonly isContentEditable = false;
  readonly within: readonly string[];

  constructor(within: readonly string[] = []) {
    this.within = within;
  }

  closest(selectors: string): FakeElement | null {
    const wanted = selectors.split(",").map((selector) => selector.trim());
    return wanted.some((selector) => this.within.includes(selector)) ? this : null;
  }
}

class FakeInput extends FakeElement {}

function press(key: string, target: FakeElement): KeyboardEvent {
  return {
    key,
    target,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    preventDefault: vi.fn(),
  } as unknown as KeyboardEvent;
}

function every(tune: HotkeyActions["tune"]): HotkeyActions {
  return {
    tune,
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

describe("permitted hotkeys", () => {
  it("leave a viewer only the keys that edit nothing", () => {
    const act = every(vi.fn());
    for (const action of Object.values(permittedHotkeys(act, false))) {
      action(1);
    }
    const ran = Object.entries(act).filter(([, action]) => vi.mocked(action).mock.calls.length > 0);
    expect(ran.map(([name]) => name).toSorted()).toEqual([
      "focusDial",
      "selectChannel",
      "selectNode",
      "showHelp",
      "stepBy",
      "toggleFull",
      "toggleView",
    ]);
    expect(permittedHotkeys(act, true)).toBe(act);
  });
});

describe("global hotkeys", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("tune from the canvas but not from inside an open dialog", () => {
    vi.stubGlobal("HTMLElement", FakeElement);
    vi.stubGlobal("HTMLInputElement", FakeInput);
    vi.stubGlobal("HTMLTextAreaElement", FakeInput);
    const { actions, tuneNode } = hotkeys({ selectedNode: DEVICE, selectedHz: 100e6 });
    const act = every(actions.tune);

    onHotkey(act, press("ArrowRight", new FakeElement(['[role="dialog"]'])));
    onHotkey(act, press("v", new FakeElement(['[role="dialog"]'])));
    expect(tuneNode).not.toHaveBeenCalled();
    expect(act.toggleView).not.toHaveBeenCalled();

    onHotkey(act, press("ArrowRight", new FakeElement()));
    expect(tuneNode).toHaveBeenCalledWith("dev", 100e6 + 12_500);
  });
});

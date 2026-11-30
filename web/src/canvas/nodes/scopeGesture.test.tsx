import type { PointerEvent as ReactPointerEvent } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FULL_VIEW } from "../../components/spectrumView";
import type { ScopeChannels } from "./scopeChannels";
import type { ScopeDisplay } from "./scopeDisplay";
import type { FrameMeta } from "./scopeFeed";
import { type ScopeGesture, useScopeGesture } from "./scopeGesture";

type GestureInput = Parameters<typeof useScopeGesture>[0];

class FakeNode {
  readonly nodeType = 1;
}
class FakeElement extends FakeNode {}

const WIDTH_PX = 1000;
const META: FrameMeta = {
  centerHz: 100_000_000,
  spanHz: 1_000_000,
  dbMin: -120,
  dbMax: 0,
  floorDb: -100,
};

function Probe({
  input,
  onGesture,
}: {
  input: GestureInput;
  onGesture: (gesture: ScopeGesture) => void;
}) {
  onGesture(useScopeGesture(input));
  return null;
}

function scopeTuning(): ScopeChannels {
  return {
    faces: new Map(),
    names: new Map(),
    owners: new Map(),
    locked: new Map(),
    heldChannel: () => false,
    selectedChannel: null,
    tunableChannel: null,
    centerHeld: false,
    selectChannel: vi.fn(),
    tuneChannel: vi.fn(),
    tuneCenter: vi.fn(),
    tuneTo: vi.fn(),
    onBandTune: vi.fn(),
    addChannelAt: vi.fn(),
  };
}

function gestureOn(tuning: ScopeChannels): ScopeGesture {
  const plot = {
    contains: () => true,
    getBoundingClientRect: () => ({ left: 0, width: WIDTH_PX }),
  } as unknown as HTMLDivElement;
  const display = { view: FULL_VIEW, setView: vi.fn() } as unknown as ScopeDisplay;
  const input: GestureInput = {
    plotRef: { current: plot },
    active: true,
    meta: META,
    channels: [],
    levels: undefined,
    display,
    hoverRef: { current: null },
    tuning,
    onHold: vi.fn(),
  };
  const held: { gesture?: ScopeGesture } = {};
  renderToStaticMarkup(
    <Probe
      input={input}
      onGesture={(gesture) => {
        held.gesture = gesture;
      }}
    />,
  );
  if (held.gesture === undefined) {
    throw new Error("the probe rendered no gesture");
  }
  return held.gesture;
}

function pointer(clientX: number): ReactPointerEvent<HTMLDivElement> {
  return {
    button: 0,
    clientX,
    clientY: 10,
    pointerId: 1,
    pointerType: "mouse",
    target: new FakeNode(),
    currentTarget: {
      setPointerCapture: vi.fn(),
      hasPointerCapture: () => true,
      releasePointerCapture: vi.fn(),
    },
  } as unknown as ReactPointerEvent<HTMLDivElement>;
}

describe("useScopeGesture", () => {
  beforeEach(() => {
    vi.stubGlobal("Node", FakeNode);
    vi.stubGlobal("Element", FakeElement);
  });

  afterEach(() => vi.unstubAllGlobals());

  it("tunes the centre to a click", () => {
    const tuning = scopeTuning();
    const gesture = gestureOn(tuning);
    gesture.onPointerDown(pointer(750));
    gesture.onPointerUp(pointer(750));
    expect(tuning.tuneCenter).toHaveBeenCalledExactlyOnceWith(100_250_000);
  });

  it("commits a centre drag where it is let go", () => {
    const tuning = scopeTuning();
    const gesture = gestureOn(tuning);
    gesture.onPointerDown(pointer(500));
    gesture.onPointerMove(pointer(600));
    gesture.onPointerUp(pointer(700));
    expect(tuning.tuneCenter).toHaveBeenLastCalledWith(99_800_000);
  });

  it("tunes nothing for a cancelled press", () => {
    const tuning = scopeTuning();
    const gesture = gestureOn(tuning);
    gesture.onPointerDown(pointer(750));
    gesture.onPointerCancel(pointer(750));
    gesture.onPointerUp(pointer(750));
    expect(tuning.tuneCenter).not.toHaveBeenCalled();
  });

  it("drops a cancelled drag where it stood", () => {
    const tuning = scopeTuning();
    const gesture = gestureOn(tuning);
    gesture.onPointerDown(pointer(500));
    gesture.onPointerMove(pointer(600));
    gesture.onPointerCancel(pointer(700));
    expect(tuning.tuneCenter).toHaveBeenCalledExactlyOnceWith(99_900_000);
  });
});

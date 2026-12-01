import { type RefObject, useReducer } from "react";
import type { SpectrumView } from "../../components/spectrumView";
import type { ScopeMenuAt } from "./ScopeMenu";
import type { FrameMeta } from "./scopeFeed";
import { onPlotSurface } from "./scopeGesture";
import { pickAt, type ScopePick } from "./scopePick";

interface Opened {
  pick: ScopePick;
  at: ScopeMenuAt;
  frame: string;
}

export interface ScopePicks {
  menu: Opened | null;
  picker: ScopePick | null;
  onContextMenu: (event: React.MouseEvent<HTMLDivElement>) => void;
  openAt: (clientX: number, clientY: number) => void;
  pickChannel: () => void;
  closeMenu: () => void;
  closePicker: () => void;
}

export interface PicksState {
  frame: string;
  menu: Opened | null;
  picker: ScopePick | null;
}

export type PicksEvent =
  | { type: "frame"; frame: string }
  | { type: "open"; menu: Opened }
  | { type: "pick" }
  | { type: "closeMenu" }
  | { type: "closePicker" };

function picksIdle(frame: string): PicksState {
  return { frame, menu: null, picker: null };
}

/** A new frame closes the menu and picker, so a view that comes back does not reopen them. */
export function scopePicksState(state: PicksState, event: PicksEvent): PicksState {
  switch (event.type) {
    case "frame":
      return event.frame === state.frame ? state : picksIdle(event.frame);
    case "open":
      return event.menu.frame === state.frame ? { ...state, menu: event.menu } : state;
    case "pick":
      return { ...state, menu: null, picker: state.menu?.pick ?? state.picker };
    case "closeMenu":
      return { ...state, menu: null };
    case "closePicker":
      return { ...state, picker: null };
  }
}

export function useScopePicks(input: {
  plotRef: RefObject<HTMLDivElement | null>;
  active: boolean;
  meta: FrameMeta | null;
  view: SpectrumView;
}): ScopePicks {
  const { plotRef, active, meta, view } = input;
  const frame = `${meta?.centerHz}:${meta?.spanHz}:${view.start}:${view.end}`;
  const [state, dispatch] = useReducer(scopePicksState, frame, picksIdle);
  if (state.frame !== frame) {
    dispatch({ type: "frame", frame });
  }
  const current = state.frame === frame;

  const openAt = (clientX: number, clientY: number): void => {
    const rect = plotRef.current?.getBoundingClientRect();
    if (!active || meta === null || rect === undefined || rect.width === 0) {
      return;
    }
    const at = (clientX - rect.left) / rect.width;
    dispatch({
      type: "open",
      menu: {
        pick: pickAt(meta.centerHz, meta.spanHz, view, at),
        at: { x: at, y: rect.height === 0 ? 0 : (clientY - rect.top) / rect.height },
        frame,
      },
    });
  };

  return {
    menu: current ? state.menu : null,
    picker: current ? state.picker : null,
    onContextMenu: (event) => {
      const plot = plotRef.current;
      if (!active || meta === null || plot === null || !onPlotSurface(event.target, plot)) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      openAt(event.clientX, event.clientY);
    },
    openAt,
    pickChannel: () => dispatch({ type: "pick" }),
    closeMenu: () => dispatch({ type: "closeMenu" }),
    closePicker: () => dispatch({ type: "closePicker" }),
  };
}

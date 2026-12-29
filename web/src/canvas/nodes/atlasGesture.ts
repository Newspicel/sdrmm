import {
  type Dispatch,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
  type SetStateAction,
  useCallback,
  useRef,
  useState,
} from "react";
import { FULL_VIEW, panView, type SpectrumView, wheelView } from "../../components/spectrumView";
import { useFaceActive, useFaceWheel } from "./NodeShell";
import { onPlotSurface, usePinchView, wheelOnPlot } from "./scopeGesture";

const DRAG_SLOP_PX = 4;

interface Drag {
  pointerX: number;
  view: SpectrumView;
  moved: boolean;
}

export interface AtlasGesture {
  active: boolean;
  panning: boolean;
  onPointerDown: (event: ReactPointerEvent<HTMLDivElement>) => void;
  onPointerMove: (event: ReactPointerEvent<HTMLDivElement>) => void;
  onPointerUp: (event: ReactPointerEvent<HTMLDivElement>) => void;
  onDoubleClick: (event: ReactMouseEvent<HTMLDivElement>) => void;
}

/** The Scope's hand on the map: the wheel and a pinch zoom, a drag pans, a double click shows all. */
export function useAtlasGesture(input: {
  plotRef: RefObject<HTMLDivElement | null>;
  view: SpectrumView;
  setView: Dispatch<SetStateAction<SpectrumView>>;
  least: number;
}): AtlasGesture {
  const { plotRef, view, setView, least } = input;
  const active = useFaceActive();
  const dragRef = useRef<Drag | null>(null);
  const [panning, setPanning] = useState(false);

  const widthOf = (): number => plotRef.current?.getBoundingClientRect().width || 1;

  const pointerFraction = (clientX: number): number => {
    const rect = plotRef.current?.getBoundingClientRect();
    return rect === undefined || rect.width === 0 ? 0 : (clientX - rect.left) / rect.width;
  };

  const pinch = usePinchView({ view, setView }, pointerFraction, least);

  useFaceWheel(
    useCallback(
      (event: WheelEvent): boolean => {
        const plot = plotRef.current;
        if (plot === null || !wheelOnPlot(event, plot, active)) {
          return false;
        }
        const rect = plot.getBoundingClientRect();
        const at = (event.clientX - rect.left) / rect.width;
        setView((current) => wheelView(current, event, at, rect.width, least));
        return true;
      },
      [plotRef, active, setView, least],
    ),
  );

  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>): void => {
    const plot = plotRef.current;
    if (!active || event.button !== 0 || plot === null || !onPlotSurface(event.target, plot)) {
      return;
    }
    if (pinch.touchDown(event)) {
      dragRef.current = null;
      setPanning(false);
      return;
    }
    dragRef.current = { pointerX: event.clientX, view, moved: false };
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>): void => {
    const drag = dragRef.current;
    if (pinch.touchMove(event) || drag === null) {
      return;
    }
    if (!drag.moved) {
      if (Math.abs(event.clientX - drag.pointerX) < DRAG_SLOP_PX) {
        return;
      }
      drag.moved = true;
      event.currentTarget.setPointerCapture(event.pointerId);
      setPanning(true);
    }
    setView(panView(drag.view, (drag.pointerX - event.clientX) / widthOf()));
  };

  const onPointerUp = (event: ReactPointerEvent<HTMLDivElement>): void => {
    if (pinch.touchUp(event)) {
      return;
    }
    dragRef.current = null;
    setPanning(false);
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
  };

  const onDoubleClick = (event: ReactMouseEvent<HTMLDivElement>): void => {
    const plot = plotRef.current;
    if (active && plot !== null && onPlotSurface(event.target, plot)) {
      setView(FULL_VIEW);
    }
  };

  return { active, panning, onPointerDown, onPointerMove, onPointerUp, onDoubleClick };
}

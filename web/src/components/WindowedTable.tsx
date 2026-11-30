import {
  type CSSProperties,
  type Dispatch,
  type ReactNode,
  type RefObject,
  type SetStateAction,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import {
  anchoredTop,
  mergeHeights,
  OVERSCAN_PX,
  pickAnchor,
  type Range,
  ROW_ESTIMATE_PX,
  rowOffsets,
  sameRange,
  type Viewport,
  windowRange,
  windowSlots,
} from "./rowWindow";

interface Measured {
  heights: ReadonlyMap<string, number>;
  estimate: number;
}

interface Layout {
  keys: readonly string[];
  offsets: Float64Array;
}

interface Sizer {
  scroller: RefObject<HTMLElement | null>;
  table: RefObject<HTMLTableElement | null>;
  layout: RefObject<Layout | null>;
  setMeasured: Dispatch<SetStateAction<Measured>>;
  setRange: Dispatch<SetStateAction<Range>>;
}

const NO_HEIGHTS: Measured = { heights: new Map(), estimate: ROW_ESTIMATE_PX };

/**
 * Screen pixels per layout pixel. A zoomed canvas scales what `getBoundingClientRect` reports,
 * while scroll positions and gaps stay in layout pixels.
 */
function scaleOf(element: HTMLElement): number {
  const layout = element.offsetHeight;
  const screen = element.getBoundingClientRect().height;
  return layout > 0 && screen > 0 ? screen / layout : 1;
}

/** The sticky head hides the body rows that scroll under it. */
function coveredBy(table: HTMLTableElement): number {
  return table.tHead?.offsetHeight ?? 0;
}

function viewportOf(table: HTMLTableElement, scroller: HTMLElement): Viewport {
  return {
    top: scroller.scrollTop,
    height: Math.max(0, scroller.clientHeight - coveredBy(table)),
  };
}

/** The height each drawn row has on screen; rows the browser has not laid out are left out. */
function drawnHeights(table: HTMLTableElement): Map<string, number> {
  const drawn = new Map<string, number>();
  const scale = scaleOf(table);
  for (const body of table.tBodies) {
    const key = body.getAttribute("data-row");
    const px = body.getBoundingClientRect().height / scale;
    if (key !== null && px > 0) {
      drawn.set(key, px);
    }
  }
  return drawn;
}

function settleRange(sizer: Sizer): void {
  const scroller = sizer.scroller.current;
  const table = sizer.table.current;
  const layout = sizer.layout.current;
  if (scroller === null || table === null || layout === null) {
    return;
  }
  const next = windowRange(layout.offsets, viewportOf(table, scroller), OVERSCAN_PX);
  sizer.setRange((range) => (sameRange(range, next) ? range : next));
}

function settle(sizer: Sizer): void {
  const table = sizer.table.current;
  const layout = sizer.layout.current;
  if (table === null || layout === null) {
    return;
  }
  const drawn = drawnHeights(table);
  sizer.setMeasured((measured) => {
    const heights = mergeHeights(measured.heights, drawn, layout.keys);
    const shortest = Math.min(...drawn.values());
    const estimate =
      Number.isFinite(shortest) && Math.abs(shortest - measured.estimate) > 0.5
        ? shortest
        : measured.estimate;
    return heights === measured.heights && estimate === measured.estimate
      ? measured
      : { heights, estimate };
  });
  settleRange(sizer);
}

/** Puts the row the reader is looking at back where it was before this render moved it. */
function holdAnchor(
  scroller: HTMLElement,
  table: HTMLTableElement,
  last: Layout | null,
  next: Layout,
  pinned: string | null,
): void {
  if (last === null) {
    return;
  }
  const view = viewportOf(table, scroller);
  const top = anchoredTop(
    pickAnchor(last.keys, last.offsets, view, pinned),
    next.keys,
    next.offsets,
  );
  if (top !== null && Math.abs(top - view.top) >= 1) {
    scroller.scrollTop += top - view.top;
  }
}

function useSettleOnChange(sizer: Sizer): void {
  useEffect(() => {
    const scroller = sizer.scroller.current;
    const table = sizer.table.current;
    if (scroller === null || table === null) {
      return;
    }
    const onScroll = (): void => settleRange(sizer);
    const observer = new ResizeObserver(() => settle(sizer));
    scroller.addEventListener("scroll", onScroll, { passive: true });
    observer.observe(scroller);
    observer.observe(table);
    return () => {
      scroller.removeEventListener("scroll", onScroll);
      observer.disconnect();
    };
  }, [sizer]);
}

/**
 * A table that draws only the rows near the viewport of `scroller`, each in its own body so its
 * height can be measured whatever it holds. It sits at the top of `scroller`, under its sticky
 * head. The row the reader looks at stays put while rows land above it, grow or reorder;
 * `pinned` (an opened row) is always drawn.
 */
export function WindowedTable({
  scroller,
  keys,
  pinned,
  columns,
  className,
  style,
  head,
  renderRow,
}: {
  scroller: RefObject<HTMLElement | null>;
  keys: readonly string[];
  pinned: string | null;
  columns: number;
  className: string;
  style?: CSSProperties;
  head: ReactNode;
  renderRow: (index: number) => ReactNode;
}) {
  const table = useRef<HTMLTableElement | null>(null);
  const layout = useRef<Layout | null>(null);
  const [measured, setMeasured] = useState(NO_HEIGHTS);
  const offsets = rowOffsets(keys, measured.heights, measured.estimate);
  const [range, setRange] = useState(() =>
    windowRange(offsets, { top: 0, height: 0 }, OVERSCAN_PX),
  );
  const [sizer] = useState<Sizer>(() => ({ scroller, table, layout, setMeasured, setRange }));

  useLayoutEffect(() => {
    const element = scroller.current;
    const next = { keys, offsets };
    if (element !== null && table.current !== null) {
      holdAnchor(element, table.current, layout.current, next, pinned);
    }
    layout.current = next;
    settle(sizer);
  });
  useSettleOnChange(sizer);

  const kept = pinned === null ? -1 : keys.indexOf(pinned);
  return (
    <table ref={table} className={className} style={style}>
      {head}
      {windowSlots(offsets, range, kept < 0 ? null : kept).map((slot) => {
        if (slot.kind === "gap") {
          return (
            <tbody key={slot.key} aria-hidden="true">
              <tr style={{ height: slot.px }}>
                <td colSpan={columns} className="p-0" />
              </tr>
            </tbody>
          );
        }
        const key = keys[slot.index] ?? "";
        return (
          <tbody key={`row:${key}`} data-row={key}>
            {renderRow(slot.index)}
          </tbody>
        );
      })}
    </table>
  );
}

export interface TimeTick {
  y: number;
  label: string;
}

const STEPS_S = [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 1800, 3600];
const DIGITS = Array.from({ length: 60 }, (_, value) => String(value).padStart(2, "0"));
const clockDate = new Date(0);

export function timeTicks(
  timeAt: (rowsBack: number) => number,
  rows: number,
  height: number,
  minGap: number,
  minY = 0,
  limit = rows,
): TimeTick[] {
  const newestTime = timeAt(0);
  if (!Number.isFinite(newestTime)) {
    return [];
  }
  const deepest = deepestKnown(timeAt, Math.min(rows, limit));
  const spanMs = deepest === null ? 0 : newestTime - timeAt(deepest);
  if (deepest === null || !(spanMs > 0)) {
    return [];
  }
  const rowPx = height / Math.max(1, rows - 1);
  const pxPerSecond = (deepest * rowPx * 1000) / spanMs;
  const step = STEPS_S.find((seconds) => seconds * pxPerSecond >= minGap);
  if (step === undefined) {
    return [];
  }
  const stepMs = step * 1000;
  const showSeconds = step < 60;
  const ticks: TimeTick[] = [];
  let newer = Math.floor(newestTime / stepMs);
  for (let back = 0; back < deepest; back++) {
    const older = Math.floor(timeAt(back + 1) / stepMs);
    if (Number.isFinite(newer) && Number.isFinite(older) && newer !== older) {
      const y = back * rowPx;
      if (y >= minY) {
        ticks.push({ y, label: formatClock(newer * stepMs, showSeconds) });
      }
    }
    newer = older;
  }
  return ticks;
}

export function formatClock(at: number, seconds: boolean): string {
  clockDate.setTime(at);
  const hh = DIGITS[clockDate.getHours()] ?? "00";
  const mm = DIGITS[clockDate.getMinutes()] ?? "00";
  if (!seconds) {
    return `${hh}:${mm}`;
  }
  const ss = DIGITS[clockDate.getSeconds()] ?? "00";
  return `${hh}:${mm}:${ss}`;
}

function deepestKnown(timeAt: (rowsBack: number) => number, rows: number): number | null {
  for (let back = rows - 1; back > 0; back--) {
    if (Number.isFinite(timeAt(back))) {
      return back;
    }
  }
  return null;
}

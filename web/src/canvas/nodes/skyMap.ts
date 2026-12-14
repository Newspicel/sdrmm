import type { SkyFrame, SkyMapCell } from "../../lib/types";

export const SKY_WIDTH = 360;
export const SKY_HEIGHT = 180;
const HALF = SKY_WIDTH / 2;
const POLE = SKY_HEIGHT / 2;
const MERIDIAN_STEP = 60;
const PARALLEL_STEP = 30;
const HOUR_DEG = 15;

export interface SkyRect {
  x: number;
  y: number;
  size: number;
}

/** Where longitude falls across the map: zero in the middle, rising to the left, as the sky is drawn. */
export function skyX(longitude_deg: number): number {
  return (((HALF - longitude_deg) % SKY_WIDTH) + SKY_WIDTH) % SKY_WIDTH;
}

export function cellRect(cell: SkyMapCell, cell_deg: number): SkyRect {
  return {
    x: skyX(cell.longitude_deg + cell_deg / 2),
    y: POLE - (cell.latitude_deg + cell_deg / 2),
    size: cell_deg,
  };
}

export function valueSpan(cells: readonly SkyMapCell[]): { low: number; high: number } | null {
  if (cells.length === 0) {
    return null;
  }
  const values = cells.map((cell) => cell.value);
  return { low: Math.min(...values), high: Math.max(...values) };
}

export function meridians(): number[] {
  return Array.from({ length: SKY_WIDTH / MERIDIAN_STEP - 1 }, (_, i) => (i + 1) * MERIDIAN_STEP);
}

export function parallels(): number[] {
  return Array.from({ length: SKY_HEIGHT / PARALLEL_STEP - 1 }, (_, i) => (i + 1) * PARALLEL_STEP);
}

function longitudeLabel(frame: SkyFrame, longitude_deg: number): string {
  return frame === "equatorial" ? `${longitude_deg / HOUR_DEG}h` : `${longitude_deg}°`;
}

/** The longitudes under the map's edges and quarters, left to right. */
export function longitudeTicks(frame: SkyFrame): string[] {
  return [180, 90, 0, 270, 180].map((longitude) => longitudeLabel(frame, longitude));
}

export function cellTitle(cell: SkyMapCell, frame: SkyFrame, unit: string): string {
  const latitude = `${cell.latitude_deg > 0 ? "+" : ""}${cell.latitude_deg.toFixed(1)}°`;
  const longitude =
    frame === "equatorial"
      ? `${(cell.longitude_deg / HOUR_DEG).toFixed(2)}h`
      : `${cell.longitude_deg.toFixed(1)}°`;
  const value = `${cell.value.toFixed(2)} ${unit}`.trim();
  return `${longitude} ${latitude}: ${value}, ${cell.readings} in ${Math.round(cell.seconds)} s`;
}

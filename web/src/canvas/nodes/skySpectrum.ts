import type { SkySpectrum } from "../../lib/types";

export interface SpectrumTrace {
  path: string;
  low: number;
  high: number;
  /** Velocity at the left and right edge, km/s. */
  from: number;
  to: number;
  /** The span the baseline fit left out, in plot units. */
  line: { x: number; width: number } | null;
  /** Where the rest frequency sits, when it is in the band. */
  rest: number | null;
}

interface Scale {
  from: number;
  to: number;
  width: number;
}

function velocityAt(spectrum: SkySpectrum, bin: number): number {
  return spectrum.first_km_s + bin * spectrum.step_km_s;
}

function across(scale: Scale, velocity: number): number {
  return ((velocity - scale.from) / (scale.to - scale.from)) * scale.width;
}

function levels(values: readonly (number | null)[]): { low: number; high: number } | null {
  const measured = values.filter((value): value is number => value !== null);
  if (measured.length === 0) {
    return null;
  }
  const low = Math.min(...measured);
  const high = Math.max(...measured);
  return high > low ? { low, high } : { low: low - 0.5, high: high + 0.5 };
}

function lineSpan(spectrum: SkySpectrum, scale: Scale): { x: number; width: number } | null {
  if (spectrum.line_to <= spectrum.line_from) {
    return null;
  }
  const one = across(scale, velocityAt(spectrum, spectrum.line_from));
  const other = across(scale, velocityAt(spectrum, spectrum.line_to - 1));
  return { x: Math.min(one, other), width: Math.abs(other - one) };
}

/** The spectrum as a path over velocity, slowest on the left, with gaps where no bin measured. */
export function spectrumTrace(
  spectrum: SkySpectrum,
  width: number,
  height: number,
): SpectrumTrace | null {
  const bins = spectrum.values.length;
  const span = levels(spectrum.values);
  if (bins < 2 || span === null || spectrum.step_km_s === 0) {
    return null;
  }
  const ends = [velocityAt(spectrum, 0), velocityAt(spectrum, bins - 1)];
  const scale: Scale = { from: Math.min(...ends), to: Math.max(...ends), width };
  let path = "";
  let drawing = false;
  spectrum.values.forEach((value, bin) => {
    if (value === null) {
      drawing = false;
      return;
    }
    const x = across(scale, velocityAt(spectrum, bin));
    const y = height - ((value - span.low) / (span.high - span.low)) * height;
    path += `${drawing ? "L" : "M"}${x.toFixed(1)} ${y.toFixed(1)}`;
    drawing = true;
  });
  return {
    path,
    low: span.low,
    high: span.high,
    from: scale.from,
    to: scale.to,
    line: lineSpan(spectrum, scale),
    rest: scale.from <= 0 && scale.to >= 0 ? across(scale, 0) : null,
  };
}

export function velocityLabel(km_s: number): string {
  const rounded = Math.round(km_s);
  return `${rounded > 0 ? "+" : ""}${rounded} km/s`;
}

export function levelLabel(value: number, unit: SkySpectrum["unit"]): string {
  return unit === "kelvin" ? `${value.toFixed(1)} K` : value.toFixed(4);
}

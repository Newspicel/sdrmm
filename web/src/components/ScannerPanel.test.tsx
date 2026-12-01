import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ScannerStatus, ScanSettings } from "../lib/types";
import { ScanReadouts, ScanStats } from "./ScannerPanel";

const SETTINGS: ScanSettings = {
  ranges: [{ start_hz: 145_600_000, stop_hz: 145_800_000, step_hz: 12_500 }],
};

const SCANNING: ScannerStatus = {
  current_hz: 145_650_000,
  hits: 2,
  settings: { ...SETTINGS, lockouts: [145_700_000] },
  state: "scanning",
  sweeps: 4,
  targets: 17,
};

function labels(html: string): string[] {
  return [...html.matchAll(/<dt[^>]*>([^<]+)/g)].map((match) => match[1] ?? "");
}

function readouts(status: ScannerStatus | null): string {
  return renderToStaticMarkup(
    <ScanReadouts
      status={status}
      settings={SETTINGS}
      active={null}
      channel={null}
      plan={null}
      onJump={null}
    />,
  );
}

describe("ScanReadouts", () => {
  it("keeps the same rows idle and scanning, so the face does not jump", () => {
    expect(labels(readouts(null))).toEqual(labels(readouts(SCANNING)));
    expect(labels(readouts(null))).toContain("Feeds");
    expect(labels(readouts(null))).toContain("Frequency");
  });
});

describe("ScanStats", () => {
  it("shows the lockout count even at zero", () => {
    const idle = renderToStaticMarkup(
      <ScanStats status={null} settings={SETTINGS} problem={null} />,
    );
    expect(idle).toContain("Locked");
    expect(idle).toContain(">0</b>");
    const scanning = renderToStaticMarkup(
      <ScanStats status={SCANNING} settings={SETTINGS} problem={null} />,
    );
    expect(scanning).toContain(">1</b>");
  });
});

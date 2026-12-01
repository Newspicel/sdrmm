import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { readouts } from "./analysis";
import { BandTable, MarkerTable } from "./Readouts";
import { resonantSweep } from "./testdata";

const ROWS = readouts(resonantSweep(11).points);

function buttons(html: string): string[] {
  return html.match(/<button[^>]*>/g) ?? [];
}

describe("readout tables", () => {
  it("lets the keyboard pick a marker and says which one is active", () => {
    const row = ROWS[3];
    if (row === undefined) {
      throw new Error("sweep too short");
    }
    const html = renderToStaticMarkup(
      <MarkerTable
        markers={[
          { id: "best", label: "Best", row },
          { id: 1, label: "1", row },
        ]}
        active={1}
        onActivate={() => {}}
        onRemove={() => {}}
      />,
    );
    const picks = buttons(html).filter((tag) => / aria-pressed="/.test(tag));
    expect(picks).toHaveLength(2);
    expect(picks[0]).toContain('aria-pressed="false"');
    expect(picks[1]).toContain('aria-pressed="true"');
  });

  it("gives every band row a button that zooms to it", () => {
    const html = renderToStaticMarkup(
      <BandTable
        fits={[
          {
            band: { label: "20m", startHz: 14_000_000, stopHz: 14_350_000 },
            bestVswr: 1.2,
            bestHz: 14_100_000,
            worstVswr: 1.8,
            points: 5,
          },
        ]}
        onFocus={() => {}}
      />,
    );
    expect(buttons(html)).toHaveLength(1);
    expect(html).toContain("20m");
  });
});

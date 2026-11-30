import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { AntennaSimulation } from "../../lib/types";
import { MatchingTable } from "./PerformanceView";
import { matchings } from "./performance";

const SIMULATION: AntennaSimulation = {
  impedance: { re: 70, im: 0 },
  gain_dbi: 2.1,
  efficiency: 0.99,
  takeoff_deg: 0,
  bearing_deg: 0,
  front_to_back_db: 0,
  polarization: "horizontal",
  azimuth: { step_deg: 2, gain_dbi: [] },
  elevation: { step_deg: 2, gain_dbi: [] },
  sweep: [],
  wires: [],
  feed_wire: 0,
  feed_segment: 0,
  wire_radius_m: 0.001,
};

describe("MatchingTable", () => {
  it("offers each network as a button and marks the chosen one", () => {
    const list = matchings(SIMULATION.impedance, 14_200_000, true);
    const html = renderToStaticMarkup(
      <MatchingTable
        simulation={SIMULATION}
        frequencyHz={14_200_000}
        list={list}
        selected="direct"
        onSelect={() => {}}
      />,
    );
    const picks = html.match(/<button[^>]*aria-pressed="(true|false)"[^>]*>/g) ?? [];
    expect(picks).toHaveLength(list.length);
    expect(picks.filter((tag) => tag.includes('aria-pressed="true"'))).toHaveLength(1);
  });
});

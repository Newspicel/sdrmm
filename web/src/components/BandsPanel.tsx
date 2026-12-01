import { useState } from "react";
import type { TuneTarget } from "../canvas/libraryTarget";
import { useBandPlan } from "../lib/useBandPlan";
import { useBandTune } from "../lib/useBandTune";
import { searchPlan, serviceEdge, serviceLabel } from "./bandPlan";
import { CHIP_SM } from "./controls";
import { ChipRows, ChoiceChip, ToggleChip } from "./face/Chips";
import { formatHz } from "./format";
import { List, ListRow, Panel, PanelHint, SearchField } from "./ListPanel";

const LIMIT = 30;

const SETTINGS = "grid grid-cols-[minmax(0,13rem)_5rem] gap-2";

export function BandsPanel({ target }: { target: TuneTarget | null }) {
  const { plan, region, regions, ruler, setRegion, setRuler } = useBandPlan();
  const tune = useBandTune(target);
  const [query, setQuery] = useState("");

  const hits = plan === null ? [] : searchPlan(plan, query, LIMIT);
  const tunable = target !== null;

  return (
    <Panel>
      <div className={SETTINGS}>
        <ChipRows>
          <ChoiceChip
            label="Region"
            title="Band plan region"
            value={region ?? ""}
            options={regions.map((entry) => ({ value: entry.id, label: entry.name }))}
            onChange={setRegion}
          />
          <ToggleChip
            label="Ruler"
            title="Draw the ruler on every scope"
            on={ruler}
            onChange={setRuler}
          />
        </ChipRows>
      </div>
      <SearchField
        placeholder="marine VHF, 70 cm ham, 145.500…"
        value={query}
        onChange={(event) => setQuery(event.target.value)}
        aria-label="Search the band plan"
      />
      {plan === null && <PanelHint>Loading the band plan…</PanelHint>}
      {plan !== null && query.trim() !== "" && hits.length === 0 && (
        <PanelHint>Nothing in {plan.region.name} matches that.</PanelHint>
      )}
      {!tunable && hits.length > 0 && (
        <PanelHint>
          {target === null ? "Select a device or decoder to tune." : "Tuning is locked here."}
        </PanelHint>
      )}
      {hits.length > 0 && (
        <List>
          {hits.map((hit) => {
            const { allocation } = hit;
            return (
              <ListRow
                key={`${hit.laneId}:${allocation.id}`}
                lead={
                  <span
                    aria-hidden
                    className={`size-2 shrink-0 rounded-inset ${serviceEdge(allocation.service)}`}
                  />
                }
                primary={allocation.name}
                badge={
                  allocation.suggested == null ? undefined : (
                    <span className={CHIP_SM}>{allocation.suggested.type}</span>
                  )
                }
                secondary={[
                  `${formatHz(allocation.start_hz)}–${formatHz(allocation.stop_hz)}`,
                  serviceLabel(allocation.service),
                  hit.laneId === "allocation" ? "" : hit.laneName,
                ]
                  .filter((part) => part !== "")
                  .join(" · ")}
                hint={allocation.notes ?? undefined}
                disabled={!tunable}
                onSelect={() => tune(allocation)}
              />
            );
          })}
        </List>
      )}
    </Panel>
  );
}

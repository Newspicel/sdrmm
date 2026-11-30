import { useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { bandPlanQuery, bandRegionsQuery } from "../../lib/api";
import { type HamBand, hamBands } from "./bands";

/** The amateur bands of the server's default region, empty until its band plan arrives. */
export function useHamBands(): HamBand[] {
  const regions = useQuery(bandRegionsQuery());
  const plan = useQuery(bandPlanQuery(regions.data?.default_region ?? null));
  return useMemo(() => (plan.data === undefined ? [] : hamBands(plan.data)), [plan.data]);
}

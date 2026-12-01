import { statusStore } from "./liveStore";
import type { SatelliteStatus } from "./types";

export const useSatelliteStore = statusStore<SatelliteStatus>("satellite", (event) =>
  event.type === "SatelliteUpdate" ? event.data.status : null,
);

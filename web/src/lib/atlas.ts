import { keepPreviousData, queryOptions } from "@tanstack/react-query";
import { client, unwrap } from "./api";
import { statusStore } from "./liveStore";
import type { AtlasEmitters, AtlasPanorama, AtlasStatus, SpectrumMonitorStatus } from "./types";

export const PANORAMA_POINTS = 1000;

export const useAtlasStore = statusStore<AtlasStatus>("atlas", (event) =>
  event.type === "AtlasUpdate" ? event.data.status : null,
);

export const useSpectrumMonitorStore = statusStore<SpectrumMonitorStatus>(
  "spectrumMonitor",
  (event) => (event.type === "SpectrumMonitorUpdate" ? event.data.status : null),
);

/** The signals of an atlas as of `revision`, so a new revision fetches them again. */
export function atlasEmittersQuery(node: string, revision: number | null) {
  return queryOptions({
    queryKey: ["get", "/api/atlas/{node}/emitters", node, revision] as const,
    queryFn: async (): Promise<AtlasEmitters> =>
      unwrap(await client.GET("/api/atlas/{node}/emitters", { params: { path: { node } } })),
    enabled: revision !== null,
    placeholderData: keepPreviousData,
    staleTime: Number.POSITIVE_INFINITY,
  });
}

/** The swept band between `startHz` and `stopHz` as of `sweeps`. */
export function atlasPanoramaQuery(
  node: string,
  sweeps: number | null,
  startHz: number | null,
  stopHz: number | null,
) {
  return queryOptions({
    queryKey: ["get", "/api/atlas/{node}/panorama", node, sweeps, startHz, stopHz] as const,
    queryFn: async (): Promise<AtlasPanorama> =>
      unwrap(
        await client.GET("/api/atlas/{node}/panorama", {
          params: {
            path: { node },
            query: {
              start_hz: startHz ?? undefined,
              stop_hz: stopHz ?? undefined,
              points: PANORAMA_POINTS,
            },
          },
        }),
      ),
    enabled: sweeps !== null && startHz !== null && stopHz !== null,
    placeholderData: keepPreviousData,
    staleTime: Number.POSITIVE_INFINITY,
  });
}

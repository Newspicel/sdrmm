import type { GeoJSONSource, Map as MapLibreMap } from "maplibre-gl";
import { describeError, recordEvent } from "../diagnostics";
import type { SurveyCell } from "../types";
import { trailBounds, unwrapTrail } from "./bounds";

interface PositionFeature {
  type: "Feature";
  geometry: { type: "Point"; coordinates: [number, number] };
  properties: { latest: boolean; at: number };
}

export interface PositionCollection {
  type: "FeatureCollection";
  features: PositionFeature[];
}

export interface PositionRouteCollection {
  type: "FeatureCollection";
  features: {
    type: "Feature";
    geometry: { type: "LineString"; coordinates: [number, number][] };
    properties: Record<string, never>;
  }[];
}

export interface TrackPoint {
  latitude: number;
  longitude: number;
  receivedAt: number;
}

export interface PointCollection {
  features: readonly { geometry: { coordinates: [number, number] } }[];
}

export function setSourceData(
  source: Pick<GeoJSONSource, "setData"> | undefined,
  data: Parameters<GeoJSONSource["setData"]>[0],
): void {
  if (source === undefined) {
    return;
  }
  Promise.resolve(source.setData(data)).catch((error: unknown) =>
    recordEvent("warn", "map", `map data: ${describeError(error)}`),
  );
}

export function positionCollection(
  tracks: readonly { samples: readonly TrackPoint[]; active: boolean }[],
): {
  points: PositionCollection;
  route: PositionRouteCollection;
} {
  const features = tracks.flatMap(({ samples, active }) =>
    samples.map((sample, index) => ({
      type: "Feature" as const,
      geometry: {
        type: "Point" as const,
        coordinates: [sample.longitude, sample.latitude] as [number, number],
      },
      properties: { latest: active && index === samples.length - 1, at: sample.receivedAt },
    })),
  );
  return {
    points: { type: "FeatureCollection", features },
    route: {
      type: "FeatureCollection",
      features: tracks.flatMap(({ samples }) =>
        samples.length < 2
          ? []
          : [
              {
                type: "Feature" as const,
                geometry: {
                  type: "LineString" as const,
                  coordinates: unwrapTrail(
                    samples.map(
                      (sample) => [sample.longitude, sample.latitude] as [number, number],
                    ),
                  ),
                },
                properties: {},
              },
            ],
      ),
    },
  };
}

export function updatePositionSources(
  pointsSource: Pick<GeoJSONSource, "setData"> | undefined,
  routeSource: Pick<GeoJSONSource, "setData"> | undefined,
  tracks: readonly { samples: readonly TrackPoint[]; active: boolean }[],
): { points: PositionCollection; route: PositionRouteCollection } {
  const collection = positionCollection(tracks);
  setSourceData(pointsSource, collection.points);
  setSourceData(routeSource, collection.route);
  return collection;
}

interface SignalFeature {
  type: "Feature";
  geometry: { type: "Point"; coordinates: [number, number] };
  properties: { level: number; observations: number };
}

export interface SignalCollection {
  type: "FeatureCollection";
  features: SignalFeature[];
}

export function signalCollection(cells: readonly SurveyCell[]): SignalCollection {
  return {
    type: "FeatureCollection",
    features: cells.map((cell) => ({
      type: "Feature",
      geometry: { type: "Point", coordinates: [cell.longitude, cell.latitude] },
      properties: { level: cell.level_dbfs, observations: cell.observations },
    })),
  };
}

export function updateSignalSource(
  source: Pick<GeoJSONSource, "setData"> | undefined,
  cells: readonly SurveyCell[],
): SignalCollection {
  const collection = signalCollection(cells);
  setSourceData(source, collection);
  return collection;
}

const TARGETS_MAX_ZOOM = 9;

interface FrameFlag {
  current: boolean;
}

export interface LineCollection {
  features: readonly { geometry: { coordinates: readonly [number, number][] } }[];
}

/// Lines count toward the frame, so a satellite opens on its ground track, not on its dot.
export function frameTargetsOnce(
  map: Pick<MapLibreMap, "fitBounds">,
  collection: PointCollection,
  framed: FrameFlag,
  lines: LineCollection = { features: [] },
): void {
  if (framed.current || collection.features.length === 0) {
    return;
  }
  framed.current = true;
  framePoints(
    map,
    [
      ...collection.features.map((feature) => feature.geometry.coordinates),
      ...lines.features.flatMap((feature) => feature.geometry.coordinates),
    ],
    TARGETS_MAX_ZOOM,
  );
}

export function framePositionOnce(
  map: Pick<MapLibreMap, "fitBounds">,
  collection: PositionCollection,
  framed: FrameFlag,
): void {
  if (framed.current || collection.features.length === 0) {
    return;
  }
  framed.current = true;
  framePoints(
    map,
    collection.features.map((feature) => feature.geometry.coordinates),
  );
}

export function frameSignalOnce(
  map: Pick<MapLibreMap, "fitBounds">,
  collection: SignalCollection,
  framed: FrameFlag,
): void {
  if (framed.current || collection.features.length === 0) {
    return;
  }
  framed.current = true;
  framePoints(
    map,
    collection.features.map((feature) => feature.geometry.coordinates),
  );
}

function framePoints(
  map: Pick<MapLibreMap, "fitBounds">,
  coordinates: readonly [number, number][],
  maxZoom = 14,
): void {
  const bounds = trailBounds(coordinates);
  if (bounds === null) {
    return;
  }
  map.fitBounds(bounds, { padding: 56, maxZoom, duration: 0 });
}

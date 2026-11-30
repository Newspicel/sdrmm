import { useMutation, useQuery } from "@tanstack/react-query";
import { useEffect } from "react";
import { controlSurvey, surveyQuery } from "./api";
import { omitNodes } from "./byNode";
import { SURVEY_LIMITS } from "./limits";
import { defineLiveStore, type LiveState } from "./liveStore";
import { clearAction, flagAction } from "./refusals";
import type { SurveyAction, SurveyCell, SurveyGrid, SurveyStop, SurveyUpdate } from "./types";
import { useSeed } from "./useSeed";

export interface SurveyState {
  cells: readonly SurveyCell[];
  recording: boolean;
  levelDbfs: number | null;
  targetHz: number | null;
  dropped: number;
  stopped: SurveyStop | null;
  behind: boolean;
}

interface Surveys {
  byNode: Readonly<Record<string, SurveyState>>;
}

interface SurveyActions {
  seed: (grid: SurveyGrid) => void;
}

export type SurveyStore = LiveState<Surveys, SurveyActions>;

export const EMPTY_SURVEY: SurveyState = {
  cells: [],
  recording: false,
  levelDbfs: null,
  targetHz: null,
  dropped: 0,
  stopped: null,
  behind: false,
};

export function cellKey(cell: SurveyCell): string {
  const lat = (cell.latitude * Math.PI) / 180;
  const cos = Math.max(SURVEY_LIMITS.min_cos_lat, Math.cos(lat));
  const x = cell.longitude * SURVEY_LIMITS.metres_per_degree_lon * cos;
  const y = cell.latitude * SURVEY_LIMITS.metres_per_degree_lat;
  const cellM = SURVEY_LIMITS.cell_m;
  return `${Math.round(cell.frequency_hz)}:${Math.round(x / cellM)}:${Math.round(y / cellM)}`;
}

export function withCell(
  cells: readonly SurveyCell[],
  cell: SurveyCell,
  held: number,
): readonly SurveyCell[] {
  const key = cellKey(cell);
  const at = cells.findIndex((existing) => cellKey(existing) === key);
  const merged =
    at === -1 ? [...cells, cell] : cells.map((existing, index) => (index === at ? cell : existing));
  return merged.length > held ? merged.slice(merged.length - held) : merged;
}

function measured(
  previous: SurveyState,
  update: SurveyUpdate,
): Pick<SurveyState, "levelDbfs" | "targetHz"> {
  if (update.stopped === "radio_gone") {
    return { levelDbfs: null, targetHz: null };
  }
  if (update.target_hz == null) {
    return { levelDbfs: previous.levelDbfs, targetHz: previous.targetHz };
  }
  return { levelDbfs: update.level_dbfs ?? null, targetHz: update.target_hz };
}

function followed(previous: SurveyState, update: SurveyUpdate): SurveyState {
  const cells =
    update.cell == null
      ? previous.cells.slice(Math.max(0, previous.cells.length - update.cells))
      : withCell(previous.cells, update.cell, update.cells);
  return {
    ...measured(previous, update),
    cells,
    recording: update.recording,
    dropped: update.dropped,
    stopped: update.stopped ?? (update.recording ? null : previous.stopped),
    behind: update.cells > cells.length,
  };
}

export const useSurveyStore = defineLiveStore<Surveys, SurveyActions>({
  name: "survey",
  lifetime: "workspace",
  initial: () => ({ byNode: {} }),
  observe: (event, set) => {
    if (event.type === "SurveyUpdate") {
      const { node, update } = event.data;
      set((state) => ({
        byNode: { ...state.byNode, [node]: followed(state.byNode[node] ?? EMPTY_SURVEY, update) },
      }));
    }
  },
  forgetNodes: (state, nodes) => ({ byNode: omitNodes(state.byNode, nodes) }),
  actions: (set) => ({
    seed: (grid) =>
      set((state) => ({
        byNode: {
          ...state.byNode,
          [grid.node]: {
            ...(state.byNode[grid.node] ?? EMPTY_SURVEY),
            cells: grid.cells,
            recording: grid.recording,
            dropped: grid.dropped ?? 0,
            behind: false,
          },
        },
      })),
  }),
});

export const SURVEY_ACTION = "Survey";

function seedSurvey(grid: SurveyGrid): void {
  useSurveyStore.getState().seed(grid);
}

export function useSurveySeed(node: string): void {
  const query = useQuery(surveyQuery(node));
  const held = useSurveyStore((store) => store.byNode[node] !== undefined);
  const behind = useSurveyStore((store) => store.byNode[node]?.behind ?? false);
  useSeed(node, SURVEY_ACTION, query, held, seedSurvey);
  const { refetch } = query;
  useEffect(() => {
    if (!behind) {
      return;
    }
    void refetch().then((result) => {
      if (result.isSuccess) {
        seedSurvey(result.data);
      }
    });
  }, [behind, refetch]);
}

export function useSurveyControl(node: string): {
  control: (action: SurveyAction) => void;
  pending: boolean;
} {
  const send = useMutation({
    mutationFn: (action: SurveyAction) => controlSurvey(node, action),
    onSuccess: (grid) => {
      seedSurvey(grid);
      clearAction(node, SURVEY_ACTION);
    },
    onError: (error) => flagAction(node, SURVEY_ACTION, error),
  });
  return { control: (action) => send.mutate(action), pending: send.isPending };
}

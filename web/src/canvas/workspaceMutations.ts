import { type QueryClient, useMutation } from "@tanstack/react-query";
import {
  activateWorkspace,
  applyWorkspace,
  cloneWorkspace,
  createWorkspace,
  deleteWorkspace,
  importWorkspace,
  STATE_KEY,
  stepWorkspace,
  updateWorkspace,
  WORKSPACES_KEY,
} from "../lib/api";
import { failuresShownTogether, useLatestFailure } from "../lib/mutations";
import type { WorkspaceDetail, WorkspaceSnapshot } from "../lib/types";
import { retryNodeState } from "../lib/useNodeStateSync";
import { useSwitchStore } from "./switches";
import { newer } from "./workspaceEdits";
import { parseWorkspaceExport } from "./workspaceExport";

const WORKSPACE_MUTATIONS = ["workspace-mutation"] as const;

/** Every workspace mutation reports here, so the newest failure is the one the workspace shows. */
const shown = failuresShownTogether(WORKSPACE_MUTATIONS);

export function useWorkspaceMutations(queryClient: QueryClient) {
  const store = (stored: WorkspaceDetail) =>
    queryClient.setQueryData<WorkspaceDetail>([...WORKSPACES_KEY, stored.id], (cached) =>
      newer(cached, stored),
    );
  const listed = () => queryClient.invalidateQueries({ queryKey: WORKSPACES_KEY });
  const revisionOf = (id: number) =>
    queryClient.getQueryData<WorkspaceDetail>([...WORKSPACES_KEY, id])?.revision ?? 0;

  const update = useMutation({
    ...shown,
    mutationFn: (variables: { id: number; revision: number; snapshot: WorkspaceSnapshot }) =>
      updateWorkspace(variables.id, {
        revision: variables.revision,
        snapshot: variables.snapshot,
      }),
    onSuccess: store,
  });
  const rename = useMutation({
    ...shown,
    mutationFn: (variables: { id: number; name: string }) =>
      updateWorkspace(variables.id, { revision: revisionOf(variables.id), name: variables.name }),
    onSuccess: store,
    onSettled: listed,
  });
  const clone = useMutation({ ...shown, mutationFn: cloneWorkspace, onSettled: listed });
  const activate = useMutation({
    ...shown,
    mutationFn: (id: number) => {
      useSwitchStore.getState().expect(id);
      return activateWorkspace(id);
    },
    onSuccess: (report) => {
      useSwitchStore.getState().publish(report);
      retryNodeState(queryClient);
    },
    onError: (_error, id) => useSwitchStore.getState().unexpect(id),
    onSettled: listed,
  });
  const create = useMutation({
    ...shown,
    mutationFn: (name: string) => createWorkspace(name),
    onSuccess: (id) => activate.mutate(id),
    onSettled: listed,
  });
  const importFile = useMutation({
    ...shown,
    mutationFn: async (file: File) => importWorkspace(parseWorkspaceExport(await file.text())),
    onSuccess: (id) => activate.mutate(id),
    onSettled: listed,
  });
  const remove = useMutation({ ...shown, mutationFn: deleteWorkspace, onSettled: listed });
  const apply = useMutation({
    ...shown,
    mutationFn: applyWorkspace,
    onSuccess: (report) => {
      if (report === null) {
        void listed();
        return;
      }
      useSwitchStore.getState().publish(report);
      retryNodeState(queryClient);
    },
  });
  const step = useMutation({
    ...shown,
    mutationFn: (variables: { id: number; step: "undo" | "redo" }) =>
      stepWorkspace(variables.id, variables.step),
    onSuccess: (stepped, variables) => {
      queryClient.setQueryData<WorkspaceDetail>([...WORKSPACES_KEY, variables.id], stepped);
      void queryClient.invalidateQueries({ queryKey: STATE_KEY });
    },
  });
  const failure = useLatestFailure(WORKSPACE_MUTATIONS);

  return {
    update,
    rename,
    clone,
    activate,
    create,
    importFile,
    remove,
    apply,
    step,
    error: failure?.message ?? null,
  };
}

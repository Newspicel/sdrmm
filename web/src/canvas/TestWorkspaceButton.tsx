import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Button } from "../components/BaseControls";
import { BTN_QUIET } from "../components/controls";
import { createTestWorkspaces, WORKSPACES_KEY } from "../lib/api";
import { useT } from "../lib/i18n/translate";
import { uiScale } from "../lib/prefs";
import { pushToast } from "../lib/toasts";

/** Draws every node face in every state into new workspaces and opens the first. */
export function TestWorkspaceButton({ onCreated }: { onCreated: (id: number) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const create = useMutation({
    mutationFn: () => createTestWorkspaces(uiScale()),
    onSuccess: (id) => onCreated(id),
    onError: (error) => pushToast(error.message),
    onSettled: () => void queryClient.invalidateQueries({ queryKey: WORKSPACES_KEY }),
  });
  return (
    <Button
      type="button"
      className={`${BTN_QUIET} justify-center`}
      title={t("workspace.testTitle")}
      disabled={create.isPending}
      onClick={() => create.mutate()}
    >
      {create.isPending ? t("workspace.testPending") : t("workspace.test")}
    </Button>
  );
}

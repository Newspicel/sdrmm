import { useMutation, useQueryClient } from "@tanstack/react-query";
import { startLesson, WORKSPACES_KEY } from "../../lib/api";
import type { LessonInfo } from "../../lib/types";
import { answerLessonInvite, beginLessonSession } from "./progress";

export function useStartLesson(onActivate: (workspaceId: number) => void) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (lesson: LessonInfo) => startLesson(lesson.id),
    onSuccess: (workspaceId, lesson) => {
      answerLessonInvite();
      beginLessonSession(lesson.id, workspaceId);
      onActivate(workspaceId);
    },
    onSettled: () => void queryClient.invalidateQueries({ queryKey: WORKSPACES_KEY }),
  });
}

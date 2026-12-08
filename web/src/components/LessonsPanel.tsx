import { useQuery } from "@tanstack/react-query";
import { Check, Play, RotateCcw } from "lucide-react";
import {
  isLessonDone,
  isLessonUpdated,
  type LessonProgress,
  useActiveLesson,
  useLessonProgress,
} from "../canvas/lessons/progress";
import { useStartLesson } from "../canvas/lessons/useStartLesson";
import { lessonsQuery } from "../lib/api";
import type { LessonInfo } from "../lib/types";
import { Button } from "./BaseControls";
import { BTN_SM } from "./controls";
import { Icon } from "./Icon";
import { List, ListRow, Panel, PanelHint } from "./ListPanel";

export function LessonsPanel({
  activeWorkspace,
  onStarted,
}: {
  activeWorkspace: number | null;
  onStarted: (workspaceId: number) => void;
}) {
  const lessons = useQuery(lessonsQuery());
  const [progress] = useLessonProgress();
  const [active] = useActiveLesson();
  const startMut = useStartLesson(onStarted);
  const list = lessons.data?.lessons ?? [];

  return (
    <Panel>
      <PanelHint>
        {lessons.isPending
          ? "Loading lessons…"
          : lessons.error !== null
            ? "Lessons failed to load."
            : courseStatus(list, progress)}
      </PanelHint>
      {list.length > 0 && (
        <List>
          {list.map((lesson, index) => (
            <LessonRow
              key={lesson.id}
              lesson={lesson}
              number={index + 1}
              progress={progress}
              runningHere={
                active !== null &&
                active.lessonId === lesson.id &&
                active.workspaceId === activeWorkspace
              }
              starting={startMut.isPending}
              onStart={() => startMut.mutate(lesson)}
            />
          ))}
        </List>
      )}
    </Panel>
  );
}

function courseStatus(list: readonly LessonInfo[], progress: LessonProgress): string {
  if (list.length === 0) {
    return "No lessons.";
  }
  const done = list.filter((lesson) => isLessonDone(lesson, progress)).length;
  return `${done} of ${list.length} done. No radio needed.`;
}

function LessonRow({
  lesson,
  number,
  progress,
  runningHere,
  starting,
  onStart,
}: {
  lesson: LessonInfo;
  number: number;
  progress: LessonProgress;
  runningHere: boolean;
  starting: boolean;
  onStart: () => void;
}) {
  const done = isLessonDone(lesson, progress);
  const updated = isLessonUpdated(lesson, progress);
  return (
    <ListRow
      lead={<LessonMark number={number} done={done} current={runningHere} />}
      primary={
        <span className="flex items-center gap-1.5">
          <span className="truncate">{lesson.name}</span>
          {updated && (
            <span className="rounded-control bg-accent/15 px-1.5 font-mono text-2xs text-accent">
              Updated
            </span>
          )}
        </span>
      }
      badge={<span className="legend shrink-0 tabular-nums">{lesson.minutes} min</span>}
      secondary={lesson.summary}
      actions={
        <Button
          type="button"
          className={BTN_SM}
          disabled={starting}
          title={`Open ${lesson.name} in a new workspace`}
          onClick={onStart}
        >
          <Icon glyph={done || runningHere ? RotateCcw : Play} size={12} />
          {runningHere ? "Restart" : done ? "Replay" : "Start"}
        </Button>
      }
    />
  );
}

/** The lesson's place in the course; a check once it is done. */
function LessonMark({
  number,
  done,
  current,
}: {
  number: number;
  done: boolean;
  current: boolean;
}) {
  if (done) {
    return (
      <span
        className="flex size-5 shrink-0 items-center justify-center rounded-full bg-ok/15 text-ok"
        title="Done"
      >
        <Icon glyph={Check} size={12} />
      </span>
    );
  }
  const ring = current ? "border-accent text-accent" : "border-line-strong text-ink-faint";
  return (
    <span
      className={`flex size-5 shrink-0 items-center justify-center rounded-full border font-mono text-2xs tabular-nums ${ring}`}
    >
      {number}
    </span>
  );
}

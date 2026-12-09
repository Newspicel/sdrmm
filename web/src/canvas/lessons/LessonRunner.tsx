import { useQuery } from "@tanstack/react-query";
import { Check, ChevronDown, ChevronUp, Lightbulb, RotateCcw, X } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button } from "../../components/BaseControls";
import { BTN_PRIMARY, BTN_SM, ICON_BTN_SM, SURFACE } from "../../components/controls";
import { Icon } from "../../components/Icon";
import { lessonsQuery } from "../../lib/api";
import { useAnySpeakerListening } from "../../lib/audio/useChannelAudio";
import type { LessonInfo, LessonStep } from "../../lib/types";
import { useWorkspaceContext } from "../context";
import type { View } from "../WorkspaceBar";
import { evaluateCheck, type LessonEvalState } from "./evaluate";
import {
  type ActiveLesson,
  clearLessonSession,
  firstIncompleteStepIndex,
  nextUnfinishedLesson,
  useActiveLesson,
  useLessonProgress,
} from "./progress";
import { useStartLesson } from "./useStartLesson";

const EMPTY_LESSONS: readonly LessonInfo[] = [];

/** How long a passed step shows its check before the next step takes its place. */
const PASS_HOLD_MS = 900;

const DOCK = "pointer-events-none absolute inset-x-0 bottom-3 z-20 flex justify-center px-3";

export function LessonRunner({
  view,
  onActivate,
}: {
  view: View;
  onActivate: (workspaceId: number) => void;
}) {
  const workspace = useWorkspaceContext();
  const lessons = useQuery(lessonsQuery());
  const [session, setSession] = useActiveLesson();
  const [progress, setProgress] = useLessonProgress();
  const [collapsed, setCollapsed] = useState(false);
  const speakerListening = useAnySpeakerListening();
  const startMut = useStartLesson(onActivate);

  const list = lessons.data?.lessons ?? EMPTY_LESSONS;
  const lesson = useMemo<LessonInfo | null>(() => {
    if (session === null || session.workspaceId !== workspace.id) {
      return null;
    }
    return list.find((entry) => entry.id === session.lessonId) ?? null;
  }, [list, session, workspace.id]);

  const evalState = useMemo<LessonEvalState>(
    () => ({
      graph: workspace.graph,
      rack: workspace.rack,
      view,
      inspected: workspace.inspected,
      devices: workspace.devices,
      speakerListening,
    }),
    [
      workspace.graph,
      workspace.rack,
      view,
      workspace.inspected,
      workspace.devices,
      speakerListening,
    ],
  );

  const stepIndex =
    lesson === null || session === null ? 0 : Math.min(session.stepIndex, lesson.steps.length);
  const step = lesson?.steps[stepIndex] ?? null;
  const completed = session?.completedSteps ?? [];
  const stepDone = step !== null && completed.includes(step.id);
  const passing = useMemo(
    () => step !== null && evaluateCheck(step.check, evalState),
    [step, evalState],
  );
  const allDone = lesson !== null && lesson.steps.every((entry) => completed.includes(entry.id));

  useEffect(() => {
    if (lesson === null || session === null || step === null || !passing || stepDone) {
      return;
    }
    const timer = setTimeout(
      () => setSession(completeStep(lesson, session, step.id)),
      PASS_HOLD_MS,
    );
    return () => clearTimeout(timer);
  }, [lesson, session, step, passing, stepDone, setSession]);

  useEffect(() => {
    if (lesson !== null && allDone && (progress[lesson.id] ?? 0) < lesson.version) {
      setProgress((held) => ({ ...held, [lesson.id]: lesson.version }));
    }
  }, [lesson, allDone, progress, setProgress]);

  if (lesson === null || session === null) {
    return null;
  }

  if (collapsed) {
    return (
      <div className={DOCK}>
        <div className={`${SURFACE} pointer-events-auto flex items-center gap-2 py-1 pr-1 pl-2.5`}>
          <span className="text-2xs text-ink-dim">{lesson.name}</span>
          <span className="w-16">
            <StepRail lesson={lesson} session={session} activeIndex={stepIndex} />
          </span>
          <Button
            type="button"
            className={ICON_BTN_SM}
            aria-label="Expand lesson"
            title="Expand lesson"
            onClick={() => setCollapsed(false)}
          >
            <Icon glyph={ChevronUp} size={14} />
          </Button>
        </div>
      </div>
    );
  }

  const nextLesson = nextUnfinishedLesson(
    list,
    { ...progress, [lesson.id]: lesson.version },
    lesson.id,
  );

  return (
    <div className={DOCK}>
      <section
        aria-label={`Lesson: ${lesson.name}`}
        className={`${SURFACE} pointer-events-auto flex w-full max-w-[34rem] flex-col gap-2.5 px-3 pt-2.5 pb-3`}
      >
        <header className="flex items-center gap-2">
          <span className="min-w-0 truncate text-2xs text-ink-dim">{lesson.name}</span>
          <span className="font-mono text-2xs text-ink-faint tabular-nums">
            {Math.min(stepIndex + 1, lesson.steps.length)}/{lesson.steps.length}
          </span>
          <span className="ml-auto flex items-center gap-0.5">
            <Button
              type="button"
              className={ICON_BTN_SM}
              aria-label="Restart lesson"
              title="Restart in a fresh workspace"
              disabled={startMut.isPending}
              onClick={() => startMut.mutate(lesson)}
            >
              <Icon glyph={RotateCcw} size={12} />
            </Button>
            <Button
              type="button"
              className={ICON_BTN_SM}
              aria-label="Collapse lesson"
              title="Collapse lesson"
              onClick={() => setCollapsed(true)}
            >
              <Icon glyph={ChevronDown} size={14} />
            </Button>
            <Button
              type="button"
              className={ICON_BTN_SM}
              aria-label="Close lesson"
              title="Close lesson"
              onClick={clearLessonSession}
            >
              <Icon glyph={X} size={14} />
            </Button>
          </span>
        </header>
        <StepRail
          lesson={lesson}
          session={session}
          activeIndex={allDone ? -1 : stepIndex}
          onSelect={(index) => setSession({ ...session, stepIndex: index })}
        />
        {allDone || step === null ? (
          <LessonDone
            next={nextLesson}
            starting={startMut.isPending}
            onNext={(next) => startMut.mutate(next)}
          />
        ) : (
          <StepCard
            key={step.id}
            step={step}
            passed={passing || stepDone}
            done={stepDone}
            onAdvance={() => setSession(completeStep(lesson, session, step.id))}
          />
        )}
      </section>
    </div>
  );
}

function completeStep(lesson: LessonInfo, session: ActiveLesson, stepId: string): ActiveLesson {
  const completedSteps = session.completedSteps.includes(stepId)
    ? session.completedSteps
    : [...session.completedSteps, stepId];
  return {
    ...session,
    completedSteps,
    stepIndex: firstIncompleteStepIndex(lesson, completedSteps),
  };
}

/** One segment per step: done steps fill, the current one is lit. */
function StepRail({
  lesson,
  session,
  activeIndex,
  onSelect,
}: {
  lesson: LessonInfo;
  session: ActiveLesson;
  activeIndex: number;
  onSelect?: (index: number) => void;
}) {
  return (
    <ol className="flex items-center gap-1" aria-label="Lesson steps">
      {lesson.steps.map((step, index) => {
        const done = session.completedSteps.includes(step.id);
        const current = index === activeIndex;
        const tone = done ? "bg-ok" : current ? "bg-accent" : "bg-line-strong";
        const label = `${index + 1}. ${step.title}${done ? " (done)" : ""}`;
        return (
          <li key={step.id} className="flex flex-1">
            {onSelect === undefined ? (
              <span className={`h-1 flex-1 rounded-full transition-colors duration-300 ${tone}`} />
            ) : (
              <Button
                type="button"
                title={label}
                aria-label={label}
                aria-current={current ? "step" : undefined}
                className="group flex h-3 flex-1 items-center"
                onClick={() => onSelect(index)}
              >
                <span
                  className={`h-1 flex-1 rounded-full transition-colors duration-300 group-hover:brightness-125 ${tone}`}
                />
              </Button>
            )}
          </li>
        );
      })}
    </ol>
  );
}

function StepCard({
  step,
  passed,
  done,
  onAdvance,
}: {
  step: LessonStep;
  passed: boolean;
  done: boolean;
  onAdvance: () => void;
}) {
  const [hint, setHint] = useState(false);
  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-start gap-2.5">
        <StepMark passed={passed} />
        <div className="min-w-0 flex-1">
          <div className={`text-sm font-medium ${passed ? "text-ok" : "text-ink"}`}>
            {step.title}
          </div>
          <p className="text-xs text-ink-dim">{step.instruction}</p>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {!passed && (
            <Button
              type="button"
              className={BTN_SM}
              aria-expanded={hint}
              onClick={() => setHint(!hint)}
            >
              <Icon glyph={Lightbulb} size={12} />
              Hint
            </Button>
          )}
          {(done || !passed) && (
            <Button
              type="button"
              className={BTN_SM}
              title={done ? "Go to the next open step" : "Mark this step done"}
              onClick={onAdvance}
            >
              {done ? "Next" : "Skip"}
            </Button>
          )}
        </div>
      </div>
      {hint && !passed && (
        <p className="ml-7.5 border-l-2 border-accent/40 pl-2 text-xs text-ink-dim">{step.hint}</p>
      )}
    </div>
  );
}

/** Empty while the step waits; a check pops in the moment the patch passes it. */
function StepMark({ passed }: { passed: boolean }) {
  if (!passed) {
    return (
      <span className="mt-0.5 size-5 shrink-0 rounded-full border border-dashed border-ink-faint" />
    );
  }
  return (
    <span className="mt-0.5 flex size-5 shrink-0 items-center justify-center rounded-full bg-ok text-panel transition duration-200 ease-out starting:scale-50 starting:opacity-0">
      <Icon glyph={Check} size={14} />
    </span>
  );
}

function LessonDone({
  next,
  starting,
  onNext,
}: {
  next: LessonInfo | null;
  starting: boolean;
  onNext: (next: LessonInfo) => void;
}) {
  return (
    <div className="flex items-center gap-2.5">
      <StepMark passed />
      <div className="min-w-0 flex-1 text-sm font-medium text-ok">Lesson complete</div>
      {next !== null && (
        <Button
          type="button"
          className={BTN_PRIMARY}
          disabled={starting}
          onClick={() => onNext(next)}
        >
          Next: {next.name}
        </Button>
      )}
      <Button type="button" className={BTN_SM} onClick={clearLessonSession}>
        Done
      </Button>
    </div>
  );
}

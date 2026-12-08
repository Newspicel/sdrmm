import {
  isBoolean,
  isFiniteNumber,
  isRecord,
  listOf,
  orNull,
  rememberedKey,
  storeRemembered,
  useRemembered,
  type Valid,
} from "../../lib/remembered";
import type { LessonInfo } from "../../lib/types";

export type LessonProgress = Readonly<Record<string, number>>;

export interface ActiveLesson {
  readonly lessonId: string;
  readonly workspaceId: number;
  readonly stepIndex: number;
  readonly completedSteps: readonly string[];
}

const PROGRESS_KEY = rememberedKey("lessonProgress");
const ACTIVE_KEY = rememberedKey("activeLesson");
const INVITED_KEY = rememberedKey("lessonInvite");

const EMPTY_PROGRESS: LessonProgress = {};
const isStringList = listOf((value: unknown): value is string => typeof value === "string");

export const isLessonProgress: Valid<LessonProgress> = (value): value is LessonProgress => {
  if (!isRecord(value)) {
    return false;
  }
  return Object.values(value).every((entry) => isFiniteNumber(entry) && entry >= 1);
};

export const isActiveLesson: Valid<ActiveLesson> = (value): value is ActiveLesson =>
  isRecord(value) &&
  typeof value.lessonId === "string" &&
  value.lessonId.length > 0 &&
  isFiniteNumber(value.workspaceId) &&
  isFiniteNumber(value.stepIndex) &&
  value.stepIndex >= 0 &&
  isStringList(value.completedSteps);

const isNullableActive = orNull(isActiveLesson);

export function useLessonProgress() {
  return useRemembered<LessonProgress>(PROGRESS_KEY, EMPTY_PROGRESS, isLessonProgress);
}

export function useActiveLesson() {
  return useRemembered<ActiveLesson | null>(ACTIVE_KEY, null, isNullableActive);
}

/** Whether the first-run invitation to the lessons was answered, by starting one or by "Not now". */
export function useLessonInviteAnswered() {
  return useRemembered<boolean>(INVITED_KEY, false, isBoolean);
}

export function answerLessonInvite(): void {
  storeRemembered(INVITED_KEY, true);
}

/** A newcomer is invited once: nothing finished, nothing running, and the invite not answered. */
export function shouldInviteToLessons(
  answered: boolean,
  lessons: readonly LessonInfo[],
  progress: LessonProgress,
  active: ActiveLesson | null,
): boolean {
  return (
    !answered &&
    active === null &&
    lessons.length > 0 &&
    !lessons.some((lesson) => (progress[lesson.id] ?? 0) > 0)
  );
}

export function beginLessonSession(lessonId: string, workspaceId: number): void {
  storeRemembered(ACTIVE_KEY, {
    lessonId,
    workspaceId,
    stepIndex: 0,
    completedSteps: [],
  } satisfies ActiveLesson);
}

export function clearLessonSession(): void {
  storeRemembered(ACTIVE_KEY, null);
}

export function isLessonDone(lesson: LessonInfo, progress: LessonProgress): boolean {
  return (progress[lesson.id] ?? 0) >= lesson.version;
}

export function isLessonUpdated(lesson: LessonInfo, progress: LessonProgress): boolean {
  const seen = progress[lesson.id] ?? 0;
  return seen > 0 && seen < lesson.version;
}

/** The lesson a "start a lesson" action opens: the first unfinished one, else the first. */
export function lessonToStart(
  lessons: readonly LessonInfo[],
  progress: LessonProgress,
): LessonInfo | null {
  return lessons.find((lesson) => !isLessonDone(lesson, progress)) ?? lessons[0] ?? null;
}

export function nextUnfinishedLesson(
  lessons: readonly LessonInfo[],
  progress: LessonProgress,
  currentId: string,
): LessonInfo | null {
  const index = lessons.findIndex((lesson) => lesson.id === currentId);
  const ordered = index >= 0 ? [...lessons.slice(index + 1), ...lessons.slice(0, index)] : lessons;
  return ordered.find((lesson) => !isLessonDone(lesson, progress)) ?? null;
}

export function firstIncompleteStepIndex(
  lesson: LessonInfo,
  completedSteps: readonly string[],
): number {
  const done = new Set(completedSteps);
  const next = lesson.steps.findIndex((step) => !done.has(step.id));
  return next === -1 ? lesson.steps.length : next;
}

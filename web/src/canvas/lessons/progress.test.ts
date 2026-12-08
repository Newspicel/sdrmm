import { describe, expect, it } from "vitest";
import type { LessonInfo } from "../../lib/types";
import {
  firstIncompleteStepIndex,
  isActiveLesson,
  isLessonDone,
  isLessonProgress,
  isLessonUpdated,
  lessonToStart,
  nextUnfinishedLesson,
  shouldInviteToLessons,
} from "./progress";

function lesson(id: string, version = 1, stepIds: readonly string[] = ["a", "b"]): LessonInfo {
  return {
    id,
    version,
    name: id,
    summary: id,
    minutes: 1,
    steps: stepIds.map((stepId) => ({
      id: stepId,
      title: stepId,
      instruction: stepId,
      hint: stepId,
      check: { kind: "speaker_listening" },
    })),
  };
}

describe("lesson progress", () => {
  it("tracks completed and updated versions", () => {
    const first = lesson("first-signal", 1);
    const updated = lesson("event-filter", 2);
    const progress = { "first-signal": 1, "event-filter": 1 };

    expect(isLessonDone(first, progress)).toBe(true);
    expect(isLessonUpdated(first, progress)).toBe(false);
    expect(isLessonDone(updated, progress)).toBe(false);
    expect(isLessonUpdated(updated, progress)).toBe(true);
  });

  it("starts the first unfinished lesson, or the first when all are done", () => {
    const lessons = [lesson("a"), lesson("b")];
    expect(lessonToStart(lessons, {})?.id).toBe("a");
    expect(lessonToStart(lessons, { a: 1 })?.id).toBe("b");
    expect(lessonToStart(lessons, { a: 1, b: 1 })?.id).toBe("a");
    expect(lessonToStart([], {})).toBeNull();
  });

  it("picks the next unfinished lesson after the current one", () => {
    const lessons = [lesson("a"), lesson("b"), lesson("c")];
    expect(nextUnfinishedLesson(lessons, { a: 1 }, "a")?.id).toBe("b");
    expect(nextUnfinishedLesson(lessons, { a: 1, c: 1 }, "b")?.id).toBeUndefined();
    expect(nextUnfinishedLesson(lessons, { b: 1 }, "b")?.id).toBe("c");
    expect(nextUnfinishedLesson(lessons, { c: 1 }, "c")?.id).toBe("a");
  });

  it("invites a newcomer once, and only a newcomer", () => {
    const lessons = [lesson("a"), lesson("b")];
    const running = { lessonId: "a", workspaceId: 1, stepIndex: 0, completedSteps: [] };
    expect(shouldInviteToLessons(false, lessons, {}, null)).toBe(true);
    expect(shouldInviteToLessons(true, lessons, {}, null)).toBe(false);
    expect(shouldInviteToLessons(false, lessons, { b: 1 }, null)).toBe(false);
    expect(shouldInviteToLessons(false, lessons, {}, running)).toBe(false);
    expect(shouldInviteToLessons(false, [], {}, null)).toBe(false);
  });

  it("finds the first incomplete step index", () => {
    const item = lesson("demo", 1, ["s1", "s2", "s3"]);
    expect(firstIncompleteStepIndex(item, [])).toBe(0);
    expect(firstIncompleteStepIndex(item, ["s1"])).toBe(1);
    expect(firstIncompleteStepIndex(item, ["s1", "s2", "s3"])).toBe(3);
  });

  it("validates stored progress and active sessions", () => {
    expect(isLessonProgress({ a: 1, b: 2 })).toBe(true);
    expect(isLessonProgress({ a: 0 })).toBe(false);
    expect(isLessonProgress("bad")).toBe(false);
    expect(
      isActiveLesson({
        lessonId: "event-filter",
        workspaceId: 4,
        stepIndex: 1,
        completedSteps: ["add-filter"],
      }),
    ).toBe(true);
    expect(isActiveLesson({ lessonId: "", workspaceId: 1, stepIndex: 0, completedSteps: [] })).toBe(
      false,
    );
  });
});

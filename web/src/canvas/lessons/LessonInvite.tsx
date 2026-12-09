import { useQuery } from "@tanstack/react-query";
import { GraduationCap, Play } from "lucide-react";
import { Button } from "../../components/BaseControls";
import { BTN_PRIMARY, BTN_QUIET, SURFACE } from "../../components/controls";
import { Icon } from "../../components/Icon";
import { lessonsQuery } from "../../lib/api";
import {
  answerLessonInvite,
  shouldInviteToLessons,
  useActiveLesson,
  useLessonInviteAnswered,
  useLessonProgress,
} from "./progress";
import { useStartLesson } from "./useStartLesson";

/** The first-run welcome: offers the first lesson once, then steps aside for good. */
export function LessonInvite({ onActivate }: { onActivate: (workspaceId: number) => void }) {
  const lessons = useQuery(lessonsQuery());
  const [progress] = useLessonProgress();
  const [active] = useActiveLesson();
  const [answered] = useLessonInviteAnswered();
  const startMut = useStartLesson(onActivate);
  const list = lessons.data?.lessons ?? [];
  const first = list[0];

  if (first === undefined || !shouldInviteToLessons(answered, list, progress, active)) {
    return null;
  }

  return (
    <div className="pointer-events-none absolute inset-x-0 bottom-3 z-20 flex justify-center px-3">
      <section
        aria-label="Welcome"
        className={`${SURFACE} pointer-events-auto flex w-full max-w-[34rem] items-center gap-3 px-3 py-2.5 transition duration-500 ease-out starting:translate-y-3 starting:opacity-0`}
      >
        <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-accent/15 text-accent">
          <Icon glyph={GraduationCap} size={16} />
        </span>
        <div className="min-w-0 flex-1">
          <div className="text-sm font-medium text-ink">New here?</div>
          <p className="text-xs text-ink-dim">
            Patch your first receiver in {first.minutes} minutes. No radio needed.
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <Button
            type="button"
            className={BTN_PRIMARY}
            disabled={startMut.isPending}
            title="Lessons stay in Library"
            onClick={() => startMut.mutate(first)}
          >
            <Icon glyph={Play} size={14} />
            Start
          </Button>
          <Button
            type="button"
            className={BTN_QUIET}
            title="Lessons stay in Library"
            onClick={answerLessonInvite}
          >
            Not now
          </Button>
        </div>
      </section>
    </div>
  );
}

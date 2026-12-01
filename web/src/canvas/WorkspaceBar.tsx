import { CircleQuestionMark, Plus, Redo2, Undo2 } from "lucide-react";
import { lazy, Suspense } from "react";
import { Button } from "../components/BaseControls";
import { BTN_PRIMARY, BTN_QUIET, ICON_BTN, segment, WELL } from "../components/controls";
import { Icon } from "../components/Icon";
import { Popover } from "../components/Popover";
import { ThemeControl } from "../components/ThemeControl";
import { type MessageKey, useT } from "../lib/i18n/translate";
import { usePeople } from "../lib/presence";
import type { WorkspaceInfo } from "../lib/types";
import { useWorkspaceContext } from "./context";
import { LinkQuality } from "./LinkQuality";
import { NodePalette } from "./NodePalette";
import { Peers } from "./Peers";
import { ThreadFaults } from "./ThreadFaults";
import { useAddNode } from "./useAddNode";
import { WorkspaceMenu } from "./WorkspaceMenu";

export type View = "patch" | "rack";

const Library = lazy(() => import("./Library").then((module) => ({ default: module.Library })));

export const VIEWS: readonly { value: View; label: MessageKey }[] = [
  { value: "patch", label: "bar.patch" },
  { value: "rack", label: "bar.rack" },
];

export function WorkspaceBar({
  view,
  onView,
  workspaces,
  activeWorkspace,
  onActivate,
  onCreate,
  onRename,
  onClone,
  onImport,
  onRemove,
  onUndo,
  onRedo,
  canUndo,
  canRedo,
  onShowHelp,
  onOpenTool,
}: {
  view: View;
  onView: (view: View) => void;
  workspaces: readonly WorkspaceInfo[];
  activeWorkspace: number | null;
  onActivate: (id: number) => void;
  onCreate: (name: string) => void;
  onRename: (id: number, name: string) => void;
  onClone: (id: number) => void;
  onImport: (file: File) => void;
  onRemove: (id: number) => void;
  onUndo: () => void;
  onRedo: () => void;
  canUndo: boolean;
  canRedo: boolean;
  onShowHelp: () => void;
  onOpenTool: (id: string) => void;
}) {
  const t = useT();
  const workspace = useWorkspaceContext();
  const add = useAddNode();
  const active = workspaces.find((entry) => entry.id === activeWorkspace) ?? null;
  const pinned = workspace.rack.slots?.length ?? 0;
  const others = usePeople().others.length;

  return (
    <header className="flex h-9 shrink-0 items-center gap-1 border-b border-line bg-linear-to-b from-panel-3 to-panel px-2">
      <img src="/icon.svg" alt="" width={20} height={20} className="shrink-0" />
      <span className="mr-1 font-mono text-sm font-medium tracking-tight text-accent">SDRmm</span>

      <Popover
        label={active?.name ?? t("bar.noWorkspace")}
        triggerClass={`${BTN_QUIET} font-mono`}
        width="w-80"
      >
        {(close) => (
          <WorkspaceMenu
            workspaces={workspaces}
            activeWorkspace={activeWorkspace}
            others={others}
            onActivate={(id) => {
              onActivate(id);
              close();
            }}
            onCreate={(name) => {
              onCreate(name);
              close();
            }}
            onRename={onRename}
            onClone={onClone}
            onImport={(file) => {
              onImport(file);
              close();
            }}
            onRemove={(id) => {
              onRemove(id);
              if (id === activeWorkspace) {
                close();
              }
            }}
          />
        )}
      </Popover>

      <Rule />

      <span className={WELL} role="group" aria-label={t("bar.view")}>
        {VIEWS.map((option) => (
          <Button
            key={option.value}
            type="button"
            className={segment(view === option.value)}
            aria-pressed={view === option.value}
            onClick={() => onView(option.value)}
          >
            {t(option.label)}
            {option.value === "rack" && pinned > 0 && (
              <span aria-hidden className="text-2xs text-ink-faint tabular-nums">
                {pinned}
              </span>
            )}
          </Button>
        ))}
      </span>

      <Rule />

      <Popover
        label={
          <>
            <Icon glyph={Plus} />
            {t("bar.add")}
          </>
        }
        title={t("bar.addTitle")}
        triggerClass={`${BTN_PRIMARY} pl-2`}
        width="w-[44rem]"
        padded={false}
      >
        {(close) => (
          <NodePalette
            onAdd={(kind, channelType) => {
              add(kind, channelType);
              close();
            }}
          />
        )}
      </Popover>

      <span className="ml-auto flex items-center gap-1">
        <ThreadFaults />
        <LinkQuality />
        <Peers />
        <Rule />
        <span className="flex items-center" role="group" aria-label={t("bar.history")}>
          <Button
            type="button"
            className={ICON_BTN}
            aria-label={t("bar.undo")}
            disabled={!canUndo}
            onClick={onUndo}
          >
            <Icon glyph={Undo2} />
          </Button>
          <Button
            type="button"
            className={ICON_BTN}
            aria-label={t("bar.redo")}
            disabled={!canRedo}
            onClick={onRedo}
          >
            <Icon glyph={Redo2} />
          </Button>
        </span>
        <Rule />
        <Popover
          label={t("bar.library")}
          triggerClass={BTN_QUIET}
          align="end"
          width="w-[44rem]"
          padded={false}
        >
          {(close) => (
            <Suspense fallback={null}>
              <Library
                onOpenTool={(id) => {
                  close();
                  onOpenTool(id);
                }}
                onActivate={(id) => {
                  close();
                  onActivate(id);
                }}
              />
            </Suspense>
          )}
        </Popover>
        <Rule />
        <ThemeControl />
        <Button type="button" className={ICON_BTN} aria-label={t("bar.help")} onClick={onShowHelp}>
          <Icon glyph={CircleQuestionMark} />
        </Button>
      </span>
    </header>
  );
}

function Rule() {
  return <span aria-hidden className="mx-1 h-4 w-px shrink-0 bg-line" />;
}

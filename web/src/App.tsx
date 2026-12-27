import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ReactFlowProvider } from "@xyflow/react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { nodeFrequencyHz, useAppHotkeys } from "./appHotkeys";
import { applyToasts, notConnectedToast } from "./canvas/applyToasts";
import { Canvas } from "./canvas/Canvas";
import { WorkspaceProvider } from "./canvas/context";
import { FullFace } from "./canvas/FullFace";
import { pruneRack } from "./canvas/graph";
import { InspectorPanel } from "./canvas/InspectorPanel";
import { InspectorProvider } from "./canvas/inspector";
import { LessonInvite } from "./canvas/lessons/LessonInvite";
import { LessonRunner } from "./canvas/lessons/LessonRunner";
import { lessonToStart, useLessonProgress } from "./canvas/lessons/progress";
import { useStartLesson } from "./canvas/lessons/useStartLesson";
import { MicrophoneOwners } from "./canvas/nodes/MicrophoneOwners";
import { usePushToTalk } from "./canvas/pushToTalk";
import { Rack } from "./canvas/Rack";
import { useSwitchStore } from "./canvas/switches";
import { useScopedState } from "./canvas/useScopedState";
import { useWorkspace } from "./canvas/useWorkspace";
import { VIEWS, type View, WorkspaceBar } from "./canvas/WorkspaceBar";
import { WorkspaceNotices } from "./canvas/WorkspaceNotices";
import { WorkspaceStart } from "./canvas/WorkspaceStart";
import { AboutPanel } from "./components/AboutPanel";
import { AccessGate } from "./components/AccessGate";
import { AutoOffDialog } from "./components/AutoOffDialog";
import { TUNE_STEPS_HZ } from "./components/dial";
import { HelpPanel } from "./components/HelpPanel";
import { ReportProblem } from "./components/ReportProblem";
import { SerialDialog } from "./components/SerialDialog";
import { ServerDown } from "./components/ServerDown";
import { Toasts } from "./components/Toasts";
import { ViewOnly } from "./components/ViewOnly";
import {
  channelTypesQuery,
  encoderTypesQuery,
  lessonsQuery,
  patchCatalogQuery,
  stateQuery,
} from "./lib/api";
import { loadCatalog, useCatalogStore } from "./lib/catalog";
import { useRefusalStore } from "./lib/refusals";
import { oneOf, rememberedKey, useRemembered } from "./lib/remembered";
import {
  activePatch,
  boundChannels,
  boundRadios,
  channelOwners,
  resolvedQuery,
} from "./lib/resolved";
import { useSignedInCanEdit } from "./lib/signedIn";
import { closeToast, pushToast } from "./lib/toasts";
import type {
  NodeProblem,
  PatchApplyReport,
  PatchCatalog,
  PatchGraph,
  WorkspaceSettings,
} from "./lib/types";
import { useChannelPatch } from "./lib/useChannelPatch";
import { useNodeStateSync } from "./lib/useNodeStateSync";
import { useNodeTune } from "./lib/useNodeTune";
import { useSdrSocket } from "./lib/useSdrSocket";
import { ToolsDialog } from "./tools/ToolsDialog";

const NO_PROBLEMS: readonly NodeProblem[] = [];
const VIEW_KEY = rememberedKey("view");
const STEP_KEY = rememberedKey("tuneStep");
const IS_VIEW = oneOf(VIEWS.map((option) => option.value));
const IS_STEP = oneOf<number>(TUNE_STEPS_HZ);

/** The first startup query that failed before it ever loaded; without it the app cannot draw. */
export function loadFault(
  ...queries: readonly { error: Error | null; data: unknown }[]
): string | null {
  const failed = queries.find((query) => query.error !== null && query.data === undefined);
  return failed?.error?.message ?? null;
}

function useCatalogLoader(catalog: PatchCatalog | undefined) {
  useEffect(() => {
    if (catalog !== undefined) {
      loadCatalog(catalog);
    }
  }, [catalog]);
}

function useApplyToasts(applied: PatchApplyReport | null, nodes: PatchGraph["nodes"]) {
  const announced = useRef<PatchApplyReport | null>(null);
  useEffect(() => {
    if (applied === null || applied === announced.current) {
      return;
    }
    announced.current = applied;
    for (const message of applyToasts(applied, nodes)) {
      pushToast(message);
    }
    useRefusalStore.getState().fromReport(applied);
  }, [applied, nodes]);
}

function useConnectedRadios(devices: ReadonlyMap<string, unknown>, nodes: PatchGraph["nodes"]) {
  useEffect(() => {
    useRefusalStore.getState().connected(devices.keys());
    for (const node of devices.keys()) {
      closeToast(notConnectedToast(nodes, node));
    }
  }, [devices, nodes]);
}

export function App() {
  const queryClient = useQueryClient();
  const [view, setView] = useRemembered<View>(VIEW_KEY, "patch", IS_VIEW);
  const [stepHz, setStepHz] = useRemembered(STEP_KEY, 100_000, IS_STEP);
  const [showHelp, setShowHelp] = useState(false);
  const [showAbout, setShowAbout] = useState(false);
  const [showReport, setShowReport] = useState(false);
  const [openTool, setOpenTool] = useState<string | null>(null);

  const state = useQuery(stateQuery());
  const channelTypes = useQuery(channelTypesQuery());
  const encoderTypes = useQuery(encoderTypesQuery());
  const catalog = useQuery(patchCatalogQuery());
  const resolvedState = useQuery(resolvedQuery());
  const lessons = useQuery(lessonsQuery());
  const [lessonProgress] = useLessonProgress();
  const canEdit = useSignedInCanEdit();
  const workspace = useWorkspace(canEdit);
  const startLessonMut = useStartLesson(workspace.activate);
  const lesson = lessonToStart(lessons.data?.lessons ?? [], lessonProgress);
  const startLesson = lesson === null ? undefined : () => startLessonMut.mutate(lesson);
  const activeId = workspace.active?.id ?? null;
  useCatalogLoader(catalog.data);
  const catalogReady = useCatalogStore((held) => held.catalog !== null);
  const [selected, setSelected] = useScopedState<string | null>(activeId, null);
  const [expanded, setExpanded] = useScopedState<string | null>(activeId, null);
  const [inspected, setInspected] = useScopedState<string | null>(activeId, null);
  const applied = useSwitchStore((held) => held.report);
  const { applyEdit } = useChannelPatch();
  const tuneNode = useNodeTune();
  const deviceSets = useMemo(() => state.data?.device_sets ?? [], [state.data?.device_sets]);
  const trunks = useMemo(() => state.data?.trunk_systems ?? [], [state.data?.trunk_systems]);
  const nodeStreams = useMemo(() => state.data?.node_streams ?? [], [state.data?.node_streams]);
  const resolved = useMemo(
    () => activePatch(resolvedState.data, activeId),
    [resolvedState.data, activeId],
  );
  const problems = resolvedState.data?.problems ?? NO_PROBLEMS;

  const { socket, retrySocket } = useSdrSocket(queryClient, workspace.error);
  const unreachable = workspace.unreachable ?? loadFault(catalog, channelTypes, encoderTypes);

  const snapshot = workspace.active?.snapshot ?? null;
  const graph: PatchGraph = useMemo(
    () => snapshot?.graph ?? { nodes: [], edges: [] },
    [snapshot?.graph],
  );
  useApplyToasts(applied, graph.nodes);

  useNodeStateSync(activeId, graph.nodes, state.data?.arrays);

  const rack = useMemo(() => pruneRack(snapshot?.rack ?? {}, graph), [snapshot?.rack, graph]);
  const settings = useMemo(() => snapshot?.settings ?? {}, [snapshot?.settings]);
  const save = workspace.save;
  const editSettings = useCallback(
    (change: Partial<WorkspaceSettings>) =>
      save((current) => ({
        ...current,
        settings: { ...current.settings, ...change },
      })),
    [save],
  );

  const devices = useMemo(() => boundRadios(resolved, deviceSets), [resolved, deviceSets]);
  useConnectedRadios(devices, graph.nodes);
  const channels = useMemo(() => boundChannels(resolved, deviceSets), [resolved, deviceSets]);
  const owners = useMemo(() => channelOwners(resolved), [resolved]);

  const context = useMemo(
    () => ({
      catalog: catalog.data ?? { nodes: [], port_types: [], event_kinds: [] },
      channelTypes: channelTypes.data?.types ?? [],
      encoderTypes: encoderTypes.data?.types ?? [],
      resolved,
      bound: devices,
    }),
    [catalog.data, channelTypes.data, encoderTypes.data, resolved, devices],
  );

  const selectedNode = graph.nodes.find((node) => node.id === selected) ?? null;
  const selectedHz = nodeFrequencyHz(selected, devices, channels, workspace.savedChannels);

  const channelNodes = graph.nodes.filter((node) => node.kind === "channel");

  const talking = usePushToTalk();
  useAppHotkeys({
    canEdit,
    selected,
    setSelected,
    selectedNode,
    selectedHz,
    channelNodes,
    graph,
    stepHz,
    channelTypes: channelTypes.data?.types ?? [],
    setStepHz,
    workspace,
    tuneNode,
    applyEdit,
    setView,
    setExpanded,
    setShowHelp,
  });

  return (
    <AccessGate onReachable={retrySocket}>
      <div className="flex h-full flex-col bg-bg text-ink">
        {socket !== null && workspace.active !== null && snapshot !== null && catalogReady && (
          <WorkspaceProvider
            value={{
              id: workspace.active.id,
              socket,
              graph,
              rack,
              settings,
              context,
              resolved,
              problems,
              deviceSets,
              trunks,
              nodeStreams,
              devices,
              channels,
              owners,
              savedChannels: workspace.savedChannels,
              selected,
              select: setSelected,
              expanded,
              expand: setExpanded,
              inspected,
              inspect: setInspected,
              talking,
              edit: workspace.save,
              editSettings,
              apply: workspace.apply,
            }}
          >
            <MicrophoneOwners />
            <ReactFlowProvider>
              <WorkspaceBar
                view={view}
                onView={setView}
                workspaces={workspace.workspaces}
                activeWorkspace={activeId}
                onActivate={workspace.activate}
                onCreate={workspace.create}
                onRename={workspace.rename}
                onClone={workspace.clone}
                onImport={workspace.importFile}
                onRemove={workspace.remove}
                onUndo={workspace.undo}
                onRedo={workspace.redo}
                canUndo={workspace.canUndo}
                canRedo={workspace.canRedo}
                onShowHelp={() => setShowHelp(true)}
                onOpenTool={setOpenTool}
              />
              {workspace.active !== null && (
                <WorkspaceNotices
                  workspace={workspace.active.id}
                  notices={workspace.active.notices ?? []}
                  catalog={context.catalog}
                />
              )}
              <InspectorProvider>
                <ViewOnly>
                  <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
                    {view === "patch" ? <Canvas key={activeId} /> : <Rack />}
                    <LessonRunner view={view} onActivate={workspace.activate} />
                    <LessonInvite onActivate={workspace.activate} />
                    <FullFace />
                  </div>
                  <InspectorPanel />
                </ViewOnly>
              </InspectorProvider>
            </ReactFlowProvider>
          </WorkspaceProvider>
        )}

        {unreachable !== null && (
          <ServerDown
            reason={unreachable}
            onReachable={retrySocket}
            onReport={() => setShowReport(true)}
          />
        )}

        {unreachable === null && workspace.active === null && !workspace.pending && (
          <WorkspaceStart onCreate={workspace.create} onStartLesson={startLesson} />
        )}

        <HelpPanel
          open={showHelp}
          onOpenChange={setShowHelp}
          onStartLesson={startLesson}
          onShowAbout={() => setShowAbout(true)}
          onShowReport={() => setShowReport(true)}
        />
        <AboutPanel open={showAbout} onOpenChange={setShowAbout} />
        <ReportProblem open={showReport} onOpenChange={setShowReport} graph={graph} />
        <ToolsDialog tool={openTool} onClose={() => setOpenTool(null)} />
        <AutoOffDialog />
        <SerialDialog />
        <Toasts onReport={() => setShowReport(true)} />
      </div>
    </AccessGate>
  );
}

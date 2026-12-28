import type { QueryClient } from "@tanstack/react-query";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { switchNotice, useSwitchStore } from "../canvas/switches";
import {
  AUDIO_RECORDINGS_KEY,
  BOOKMARKS_KEY,
  CHANNEL_TYPES_KEY,
  DECODER_LOG_GROUPS,
  DECODER_LOG_KEY,
  DEVICES_KEY,
  ENCODER_TYPES_KEY,
  PATCH_CATALOG_KEY,
  PHONES_KEY,
  PRESETS_KEY,
  RECORDINGS_KEY,
  SAVED_RADIOS_KEY,
  STATE_KEY,
  TEMPLATES_KEY,
  WORKSPACES_KEY,
  webTransportOffer,
} from "./api";
import { audioEngine } from "./audio/useChannelAudio";
import { recordEvent } from "./diagnostics";
import { portHub } from "./ports";
import { iqHub, symbolHub } from "./portTaps";
import "./liveStores";
import { connectionLost, observeLive } from "./liveStore";
import { authorKey, savedName } from "./presence";
import { refresh, refreshKey } from "./refresh";
import { observeResolved } from "./resolved";
import { sinkHub } from "./sinks";
import { spectrumHub } from "./spectrum";
import { surfaceHub } from "./surface";
import { pushToast } from "./toasts";
import type { ServerEvent, StateScope, WorkspacesResponse } from "./types";
import { retryNodeState } from "./useNodeStateSync";
import { videoHub } from "./video";
import { SdrSocket } from "./ws";

/** Grouping reads every matching row of the log, so it refreshes less often than the log grows. */
export const LOG_GROUPS_REST_MS = 5_000;

export function useSdrSocket(queryClient: QueryClient, workspaceError: string | null) {
  const [socket, setSocket] = useState<SdrSocket | null>(null);
  const onServerEvent = useCallback(
    (event: ServerEvent) => {
      switch (event.type) {
        case "Hello":
          invalidateReads(queryClient);
          break;
        case "StateChanged":
          invalidateScope(queryClient, event.data.scope);
          break;
        case "PatchResolved":
        case "NodeProblems":
          observeResolved(queryClient, event);
          break;
        case "WorkspaceSwitched": {
          const switched = useSwitchStore.getState().observe(event);
          retryNodeState(queryClient);
          if (switched !== null && !switched.mine) {
            pushToast(
              switchNotice(switched, queryClient.getQueryData<WorkspacesResponse>(WORKSPACES_KEY)),
              "info",
            );
          }
          break;
        }
        case "Error":
          pushToast(event.data.message);
          break;
        default:
          break;
      }
    },
    [queryClient],
  );
  const onServerEventRef = useRef(onServerEvent);
  useLayoutEffect(() => {
    onServerEventRef.current = onServerEvent;
  });

  useEffect(() => {
    const s = new SdrSocket("/api/ws", webTransportOffer);
    s.on("event", (event) => onServerEventRef.current(event));
    let up = false;
    s.on("status", (now) => {
      if (up && !now) {
        pushToast("Lost the server: reconnecting");
      } else if (!up && now) {
        recordEvent("info", "socket", `connected over ${s.transport() ?? "nothing"}`);
      }
      if (now) {
        s.send({ type: "SubscribeDiagnostics", data: { enabled: true } });
        s.send({ type: "Present", data: { author: authorKey(), name: savedName() } });
      } else {
        connectionLost();
      }
      up = now;
    });
    s.on("event", observeLive);
    portHub.attach(s);
    spectrumHub.attach(s);
    iqHub.attach(s);
    symbolHub.attach(s);
    videoHub.attach(s);
    surfaceHub.attach(s);
    sinkHub.attach(s);
    audioEngine.attach(s);
    const followVisibility = () => {
      const visible = document.visibilityState === "visible";
      for (const hub of [spectrumHub, iqHub, symbolHub, videoHub, surfaceHub, sinkHub]) {
        hub.setVisible(visible);
      }
    };
    followVisibility();
    document.addEventListener("visibilitychange", followVisibility);
    // oxlint-disable-next-line react/set-state-in-effect -- the socket is the external system this effect installs, and every consumer reads it from state
    setSocket(s);
    s.connect();
    return () => {
      document.removeEventListener("visibilitychange", followVisibility);
      portHub.detach();
      spectrumHub.detach();
      iqHub.detach();
      symbolHub.detach();
      videoHub.detach();
      surfaceHub.detach();
      sinkHub.detach();
      audioEngine.detach();
      s.close();
    };
  }, []);

  useEffect(() => {
    if (workspaceError !== null) {
      pushToast(`Workspace: ${workspaceError}`);
    }
  }, [workspaceError]);

  const retrySocket = useCallback(() => socket?.retryNow(), [socket]);

  return { socket, retrySocket };
}

export function invalidateReads(queryClient: QueryClient): void {
  refresh(queryClient, "reads", { predicate: (query) => query.queryKey[0] === "get" });
}

export function invalidateScope(queryClient: QueryClient, scope: StateScope): void {
  switch (scope.scope) {
    case "all":
      invalidateReads(queryClient);
      break;
    case "devices":
      refreshKey(queryClient, STATE_KEY);
      refreshKey(queryClient, DEVICES_KEY);
      refreshKey(queryClient, TEMPLATES_KEY);
      break;
    case "device_set":
    case "arrays":
      refreshKey(queryClient, STATE_KEY);
      break;
    case "presets":
      refreshKey(queryClient, PRESETS_KEY);
      break;
    case "bookmarks":
      refreshKey(queryClient, BOOKMARKS_KEY);
      break;
    case "saved_radios":
      refreshKey(queryClient, SAVED_RADIOS_KEY);
      break;
    case "recordings":
      refreshKey(queryClient, RECORDINGS_KEY);
      refreshKey(queryClient, AUDIO_RECORDINGS_KEY);
      break;
    case "workspaces":
      refreshKey(queryClient, WORKSPACES_KEY);
      break;
    case "workspace":
      refreshKey(queryClient, [...WORKSPACES_KEY, scope.id], true);
      break;
    case "decoder_log":
      refresh(queryClient, "decoder log", {
        queryKey: DECODER_LOG_KEY,
        predicate: (query) => query.queryKey[DECODER_LOG_KEY.length] !== DECODER_LOG_GROUPS,
      });
      refresh(
        queryClient,
        "decoder log groups",
        { queryKey: [...DECODER_LOG_KEY, DECODER_LOG_GROUPS] },
        LOG_GROUPS_REST_MS,
      );
      break;
    case "images":
      break;
    case "phones":
      refreshKey(queryClient, PHONES_KEY);
      break;
    case "missions":
      break;
    case "decoders":
      refreshKey(queryClient, CHANNEL_TYPES_KEY);
      refreshKey(queryClient, ENCODER_TYPES_KEY);
      refreshKey(queryClient, PATCH_CATALOG_KEY);
      refreshKey(queryClient, WORKSPACES_KEY);
      break;
  }
}

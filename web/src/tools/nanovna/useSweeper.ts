import { useCallback, useEffect, useRef, useState } from "react";
import { runTool } from "../../lib/api";
import type { NanoVnaSweep, NanoVnaSweepRequest } from "../../lib/types";
import { nanoVnaSweep, nanoVnaSweepRequest } from "./nanovna";

export interface Sweeper {
  sweep: NanoVnaSweep | null;
  at: number;
  busy: boolean;
  live: boolean;
  error: string | null;
  count: number;
  once: (request: NanoVnaSweepRequest) => void;
  setLive: (live: boolean) => void;
}

/** Whether the live loop starts another sweep: live, idle, wanted on screen, with a range. */
export function sweepsAgain(
  live: boolean,
  busy: boolean,
  enabled: boolean,
  request: NanoVnaSweepRequest | null,
): request is NanoVnaSweepRequest {
  return live && !busy && enabled && request !== null;
}

/**
 * `enabled` pauses the live loop while its view is hidden, so no sweep queues unseen. Live ends
 * when the instrument goes away (`request` null) and stays off until turned on again.
 */
export function useSweeper(request: NanoVnaSweepRequest | null, enabled = true): Sweeper {
  const [sweep, setSweep] = useState<{ sweep: NanoVnaSweep; at: number } | null>(null);
  const [busy, setBusy] = useState(false);
  const [live, setLiveState] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [count, setCount] = useState(0);
  const mounted = useRef(true);
  const latest = useRef(request);

  if (live && request === null) {
    setLiveState(false);
  }

  useEffect(() => {
    latest.current = request;
  }, [request]);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const once = useCallback(async (next: NanoVnaSweepRequest) => {
    setBusy(true);
    try {
      const result = nanoVnaSweep(await runTool(nanoVnaSweepRequest(next)));
      if (!mounted.current) {
        return;
      }
      if (result === null) {
        throw new Error("The instrument answered without a sweep");
      }
      setSweep({ sweep: result, at: Date.now() });
      setError(null);
      setCount((value) => value + 1);
    } catch (failure) {
      if (mounted.current) {
        setError(failure instanceof Error ? failure.message : String(failure));
        setLiveState(false);
      }
    } finally {
      if (mounted.current) {
        setBusy(false);
      }
    }
  }, []);

  useEffect(() => {
    const next = latest.current;
    if (sweepsAgain(live, busy, enabled, next)) {
      void once(next);
    }
  }, [live, busy, enabled, once]);

  const setLive = useCallback((next: boolean) => {
    setLiveState(next && latest.current !== null);
  }, []);

  return {
    sweep: sweep?.sweep ?? null,
    at: sweep?.at ?? 0,
    busy,
    live,
    error,
    count,
    once: (next) => void once(next),
    setLive,
  };
}

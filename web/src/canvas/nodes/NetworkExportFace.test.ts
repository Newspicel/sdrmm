import { MutationObserver } from "@tanstack/react-query";
import { describe, expect, it, vi } from "vitest";
import {
  networkExportControlsLocked,
  networkExportMutationOptions,
} from "../../components/networkExport";
import { toaster } from "../../lib/toasts";
import type { NetworkExportSettings, NetworkExportStatus } from "../../lib/types";
import { createQueryClient } from "../../Root";

const settings: NetworkExportSettings = {
  transport: "tcp",
  format: "ci16_le",
  address: "analysis.local:7355",
};

const status: NetworkExportStatus = {
  node: "net-a",
  stream: 2,
  settings,
  sample_rate: 2_400_000,
  center_hz: 100_000_000,
  samples: 10,
  bytes: 40,
  packets: 1,
  overruns: 0,
};

describe("NetworkExportFace lifecycle", () => {
  it("sends start and stop to the node, which the server resolves to its source", async () => {
    const request = vi.fn(async () => ({ result: "network_export" as const, with: status }));
    const options = networkExportMutationOptions("net-a", request);

    await options.mutationFn("start");
    await options.mutationFn("stop");

    expect(request).toHaveBeenNthCalledWith(1, "net-a", {
      action: "network_export",
      with: "start",
    });
    expect(request).toHaveBeenNthCalledWith(2, "net-a", { action: "network_export", with: "stop" });
  });

  it("locks settings during a request and throughout an active export", () => {
    expect(networkExportControlsLocked({ kind: "ready" }, false)).toBe(false);
    expect(networkExportControlsLocked({ kind: "ready" }, true)).toBe(true);
    expect(networkExportControlsLocked({ kind: "active", status }, false)).toBe(true);
  });

  it("toasts a refused request once", async () => {
    toaster.dismiss();
    const request = vi.fn(async () => {
      throw new Error("destination refused");
    });
    const observer = new MutationObserver(
      createQueryClient(),
      networkExportMutationOptions("net-a", request),
    );
    await observer.mutate("start").catch(() => undefined);
    expect(toaster.toasts().map((toast) => toast.title)).toEqual(["destination refused"]);
  });
});

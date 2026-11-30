import { useMutation } from "@tanstack/react-query";
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, renderHook, update, waitFor, withQueries } from "../test/dom";
import { failuresShownTogether, useLatestFailure } from "./mutations";

const GROUP = ["group"] as const;

function useGroup() {
  const first = useMutation({
    ...failuresShownTogether(GROUP),
    mutationFn: (fail: boolean) => run(fail, "first"),
  });
  const second = useMutation({
    ...failuresShownTogether(GROUP),
    mutationFn: (fail: boolean) => run(fail, "second"),
  });
  return { first, second, failure: useLatestFailure(GROUP)?.message ?? null };
}

async function run(fail: boolean, name: string): Promise<void> {
  if (fail) {
    throw new Error(`${name} failed`);
  }
}

describe("useLatestFailure", () => {
  afterEach(cleanup);

  it("shows the newest failure in a group, whichever mutation ran it", async () => {
    const hook = await renderHook(useGroup, undefined, withQueries);
    expect(hook.current.failure).toBeNull();

    await update(() => hook.current.first.mutate(true));
    await waitFor(() => expect(hook.current.failure).toBe("first failed"));

    await update(() => hook.current.second.mutate(true));
    await waitFor(() => expect(hook.current.failure).toBe("second failed"));
  });

  it("clears once a newer action in the group lands", async () => {
    const hook = await renderHook(useGroup, undefined, withQueries);
    await update(() => hook.current.first.mutate(true));
    await waitFor(() => expect(hook.current.failure).toBe("first failed"));

    await update(() => hook.current.second.mutate(false));
    await waitFor(() => expect(hook.current.failure).toBeNull());
  });
});

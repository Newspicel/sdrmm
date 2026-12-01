import { type QueryClient, useQuery } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import { renderHook, testQueryClient, update, waitFor, withQueries } from "../test/dom";
import { useRefusalStore } from "./refusals";
import { useSeed } from "./useSeed";

interface Seen {
  samples: number;
}

interface Props {
  held: boolean;
  read: () => Promise<Seen>;
}

const KEY = ["seed", "tri"] as const;
const ACTION = "Fusion";

async function one(): Promise<Seen> {
  return { samples: 1 };
}

async function unknown(): Promise<Seen> {
  throw new Error("no triangulation tri");
}

function seeded(props: Props, client: QueryClient = testQueryClient()) {
  const apply = vi.fn<(seen: Seen) => void>();
  const useSeeded = ({ held, read }: Props) => {
    const query = useQuery({ queryKey: KEY, queryFn: read });
    useSeed("tri", ACTION, query, held, apply);
  };
  return renderHook(useSeeded, props, (ui) => withQueries(ui, client)).then((hook) => ({
    hook,
    apply,
  }));
}

function alerts(): string[] {
  return (useRefusalStore.getState().byNode.tri ?? []).map((refusal) => refusal.reason);
}

afterEach(() => useRefusalStore.getState().reset());

describe("useSeed", () => {
  it("plants what the query read, once", async () => {
    const { hook, apply } = await seeded({ held: false, read: one });
    await waitFor(() => expect(apply).toHaveBeenCalledExactlyOnceWith({ samples: 1 }));
    await hook.rerender({ held: false, read: one });
    expect(apply).toHaveBeenCalledOnce();
  });

  it("never plants over live state", async () => {
    const client = testQueryClient();
    const { hook, apply } = await seeded({ held: true, read: one }, client);
    await waitFor(() => expect(client.getQueryData(KEY)).toEqual({ samples: 1 }));
    await hook.rerender({ held: true, read: one });
    await hook.rerender({ held: false, read: one });
    expect(apply).not.toHaveBeenCalled();
  });

  it("plants the read after a reconnect, not the copy held before it", async () => {
    const client = testQueryClient();
    let samples = 1;
    const read = async () => ({ samples });
    const { apply } = await seeded({ held: false, read }, client);
    await waitFor(() => expect(apply).toHaveBeenCalledOnce());
    samples = 7;
    await update(() => client.invalidateQueries({ queryKey: KEY }));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(2));
    expect(apply.mock.calls.map(([seen]) => seen.samples)).toEqual([1, 7]);
  });

  it("flags a read that failed until live state arrives", async () => {
    const { hook } = await seeded({ held: false, read: unknown });
    await waitFor(() => expect(alerts()).toEqual(["Fusion: no triangulation tri"]));
    await hook.rerender({ held: true, read: unknown });
    expect(alerts()).toEqual([]);
  });

  it("clears the flag once a later read lands", async () => {
    const client = testQueryClient();
    let known = false;
    const read = async (): Promise<Seen> => {
      if (!known) {
        throw new Error("no triangulation tri");
      }
      return { samples: 2 };
    };
    const { apply } = await seeded({ held: false, read }, client);
    await waitFor(() => expect(alerts()).toHaveLength(1));
    known = true;
    await update(() => client.refetchQueries({ queryKey: KEY }));
    await waitFor(() => expect(apply).toHaveBeenCalledExactlyOnceWith({ samples: 2 }));
    expect(alerts()).toEqual([]);
  });
});

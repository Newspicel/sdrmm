import { describe, expect, it } from "vitest";
import { AccessGate } from "../components/AccessGate";
import { useSignedInCanEdit } from "../lib/signedIn";
import type { UserRole } from "../lib/types";
import { renderHook, waitFor, withQueries } from "../test/dom";
import { fakeServer } from "../test/fakeServer";
import { useWorkspace } from "./useWorkspace";

const APPLY = "POST /api/workspaces/1/apply";

async function loadAs(role: UserRole) {
  const server = fakeServer({
    "GET /api/auth": () => ({ token_required: false, sign_in: true }),
    "GET /api/me": () => ({ name: "Test", role }),
    "GET /api/workspaces": () => ({ active: 1, workspaces: [{ id: 1, name: "One" }] }),
    "GET /api/workspaces/1": () => ({
      id: 1,
      name: "One",
      revision: 1,
      snapshot: { graph: { nodes: [], edges: [] } },
    }),
    [APPLY]: () => Response.json({ error: "forbidden" }, { status: 403 }),
  });
  const hook = await renderHook(
    () => {
      const canEdit = useSignedInCanEdit();
      return { canEdit, workspace: useWorkspace(canEdit) };
    },
    null,
    (ui) =>
      withQueries(
        <>
          <AccessGate onReachable={() => {}}>app</AccessGate>
          {ui}
        </>,
      ),
  );
  await waitFor(() => expect(hook.current.workspace.active?.id).toBe(1));
  await waitFor(() => expect(server.calls("GET /api/me")).toBe(1));
  return { server, hook };
}

describe("useWorkspace", () => {
  it("applies the loaded workspace once for an operator", async () => {
    const { server, hook } = await loadAs("operator");
    await waitFor(() => expect(server.calls(APPLY)).toBe(1));
    expect(hook.current.canEdit).toBe(true);
  });

  it("applies nothing for a viewer and shows no error", async () => {
    const { server, hook } = await loadAs("viewer");
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(hook.current.canEdit).toBe(false);
    expect(server.calls(APPLY)).toBe(0);
    expect(hook.current.workspace.error).toBeNull();
  });
});

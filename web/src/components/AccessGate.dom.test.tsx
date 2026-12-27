import { beforeEach, describe, expect, it, vi } from "vitest";
import { setToken } from "../lib/auth";
import { button, click, render, waitFor, withQueries } from "../test/dom";
import { type FakeServer, fakeServer } from "../test/fakeServer";
import { AccessGate } from "./AccessGate";

const down = () => Response.json({ error: "gone" }, { status: 502 });
const OPEN = { token_required: false, sign_in: false };
const GUARDED = { token_required: true, sign_in: false };

async function gate(server: FakeServer) {
  const onReachable = vi.fn();
  const { container } = await render(
    withQueries(<AccessGate onReachable={onReachable}>The app</AccessGate>),
  );
  await waitFor(() => expect(server.calls("GET /api/auth")).toBeGreaterThan(0));
  return { container, onReachable };
}

describe("AccessGate", () => {
  beforeEach(() => setToken(null));

  it("says the server is down when the first request fails, and recovers", async () => {
    const server = fakeServer({ "GET /api/auth": down, "GET /api/me": down });
    const { container, onReachable } = await gate(server);
    await waitFor(() => expect(container.textContent).toContain("Can't reach the server"));

    server.route("GET /api/auth", () => OPEN);
    await click(button(container, "Try again"));
    await waitFor(() => expect(container.textContent).toBe("The app"));
    expect(onReachable).toHaveBeenCalledOnce();
  });

  it("asks for the token only when the server refuses this browser", async () => {
    const server = fakeServer({ "GET /api/auth": () => GUARDED, "GET /api/me": down });
    const { container } = await gate(server);
    await waitFor(() => expect(container.textContent).toContain("Can't reach the server"));
    expect(container.querySelector('[aria-label="Shared token"]')).toBeNull();

    server.route("GET /api/me", () => Response.json({ error: "unauthorized" }, { status: 401 }));
    await click(button(container, "Try again"));
    await waitFor(() =>
      expect(container.querySelector('[aria-label="Shared token"]')).not.toBeNull(),
    );
  });
});

import { describe, expect, it } from "vitest";
import { renderHook, update } from "../test/dom";
import { useScopedState } from "./useScopedState";

function scoped(scope: number | null) {
  return renderHook((held: number | null) => useScopedState<string | null>(held, null), scope);
}

describe("useScopedState", () => {
  it("holds a value while its workspace is shown", async () => {
    const hook = await scoped(1);
    await update(() => hook.current[1]("scope"));
    expect(hook.current[0]).toBe("scope");
    await hook.rerender(1);
    expect(hook.current[0]).toBe("scope");
  });

  it("forgets the value when the workspace changes, also on the way back", async () => {
    const hook = await scoped(1);
    await update(() => hook.current[1]("scope"));
    await hook.rerender(2);
    expect(hook.current[0]).toBeNull();
    await update(() => hook.current[1]("dial"));
    await hook.rerender(1);
    expect(hook.current[0]).toBeNull();
  });

  it("updates from the initial value, not from one another workspace left", async () => {
    const hook = await scoped(1);
    await update(() => hook.current[1]("scope"));
    await hook.rerender(2);
    await update(() => hook.current[1]((held) => `${held ?? "none"} then dial`));
    expect(hook.current[0]).toBe("none then dial");
  });
});

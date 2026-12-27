import {
  MutationObserver,
  type MutationObserverOptions,
  onlineManager,
  QueryObserver,
} from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { clientEvents, resetEvents } from "./lib/diagnostics";
import { toaster } from "./lib/toasts";
import { createQueryClient } from "./Root";

const SOURCES: Record<string, string> = import.meta.glob("./**/*.{ts,tsx}", {
  query: "?raw",
  import: "default",
  eager: true,
});

const TOASTERS = /\b(pushToast|toastError|failAction)\b/;
const OPEN = "([{";
const CLOSE = ")]}";

function skipQuoted(text: string, at: number): number {
  const quote = text[at];
  let i = at + 1;
  while (i < text.length && text[i] !== quote) {
    i += text[i] === "\\" ? 2 : 1;
  }
  return i;
}

/** The end of the expression starting at `start`: the first `,` `;` or unmatched closer. */
function expressionEnd(text: string, start: number): number {
  let depth = 0;
  for (let i = start; i < text.length; i += 1) {
    const char = text[i] ?? "";
    if (char === '"' || char === "'" || char === "`") {
      i = skipQuoted(text, i);
    } else if (OPEN.includes(char)) {
      depth += 1;
    } else if (CLOSE.includes(char)) {
      if (depth === 0) {
        return i;
      }
      depth -= 1;
    } else if (depth === 0 && (char === "," || char === ";")) {
      return i;
    }
  }
  return text.length;
}

/** The source of a same-file `function name` or `const name =`, or "" when it lives elsewhere. */
function definition(text: string, name: string): string {
  const found = new RegExp(`(?:function\\s+${name}\\b[^{]*|const\\s+${name}\\b[^=]*=)`).exec(text);
  if (found === null) {
    return "";
  }
  const start = found.index + found[0].length;
  return text.slice(start, expressionEnd(text, start));
}

/** Every `onError` in a file that runs mutations whose handler toasts by itself. */
export function toastingMutationHandlers(text: string): string[] {
  if (!/\b(useMutation|mutationFn)\b/.test(text)) {
    return [];
  }
  const found: string[] = [];
  for (const match of text.matchAll(/\bonError\s*(:\s*|(?=[,}\s]))/g)) {
    const start = match.index + match[0].length;
    const handler = text.slice(start, expressionEnd(text, start)).trim() || "onError";
    const body = /^[A-Za-z_$][\w$]*$/.test(handler) ? handler + definition(text, handler) : handler;
    if (TOASTERS.test(body)) {
      found.push(handler);
    }
  }
  return found;
}

const shown = () => toaster.toasts().map((toast) => toast.title);

async function run(options: MutationObserverOptions) {
  const observer = new MutationObserver(createQueryClient(), options);
  await observer.mutate().catch(() => undefined);
  return observer.getCurrentResult();
}

describe("createQueryClient", () => {
  beforeEach(() => {
    toaster.dismiss();
    resetEvents();
  });

  it("toasts a failed mutation that says nothing of its own", async () => {
    const result = await run({ mutationFn: () => Promise.reject(new Error("radio gone")) });

    expect(result.error?.message).toBe("radio gone");
    expect(shown()).toEqual(["radio gone"]);
  });

  it("leaves an inline failure to the view that draws it", async () => {
    const result = await run({
      mutationFn: () => Promise.reject(new Error("name taken")),
      meta: { errors: "inline" },
    });

    expect(result.error?.message).toBe("name taken");
    expect(shown()).toEqual([]);
    expect(clientEvents().map((event) => event.message)).toContain("name taken");
  });

  it("toasts once beside a mutation's own onError", async () => {
    const own = vi.fn();
    await run({ mutationFn: () => Promise.reject(new Error("refused")), onError: own });

    expect(own).toHaveBeenCalledOnce();
    expect(toaster.toasts()).toHaveLength(1);
    expect(toaster.toasts()[0]?.data).toMatchObject({ repeats: 0 });
  });

  it("lets a mutation pick per failure", async () => {
    const meta = {
      errors: (error: Error) => (error.message === "held" ? "log" : "toast"),
    } as const;
    await run({ mutationFn: () => Promise.reject(new Error("held")), meta });
    await run({ mutationFn: () => Promise.reject(new Error("lost")), meta });

    expect(shown()).toEqual(["lost"]);
  });
});

describe("requests while the browser reports no network", () => {
  beforeEach(() => onlineManager.setOnline(false));
  afterEach(() => onlineManager.setOnline(true));

  it("still run, since the server may be on this machine", async () => {
    expect((await run({ mutationFn: async () => "tuned" })).data).toBe("tuned");
    const observer = new QueryObserver(createQueryClient(), {
      queryKey: ["state"],
      queryFn: async () => "read",
    });
    const stop = observer.subscribe(() => undefined);
    await vi.waitFor(() => expect(observer.getCurrentResult().data).toBe("read"));
    stop();
  });
});

describe("mutation failures", () => {
  it("reach the operator through the client, never a toast of their own", () => {
    const offenders = Object.entries(SOURCES).flatMap(([path, text]) =>
      toastingMutationHandlers(text).map((handler) => `${path}: onError ${handler}`),
    );
    expect(offenders).toEqual([]);
  });

  it("are found inline, by name and through a spread", () => {
    const source = `
      function fail(error: Error): void { pushToast(error.message); }
      const settled = { onError: (error: Error) => toastError(error) };
      useMutation({ mutationFn: save, onError: fail, onSettled: refresh });
      useMutation({ mutationFn: drop, onError: (error) => flagAction(node, "Drop", error) });
    `;
    expect(toastingMutationHandlers(source)).toEqual([
      "(error: Error) => toastError(error)",
      "fail",
    ]);
  });
});

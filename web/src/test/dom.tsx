import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode, useEffect } from "react";
import { createRoot } from "react-dom/client";

export interface Rendered {
  readonly container: HTMLElement;
  rerender: (ui: ReactNode) => Promise<void>;
  unmount: () => Promise<void>;
}

export interface RenderedHook<P, R> {
  /** What the hook returned on its latest render. */
  readonly current: R;
  rerender: (props: P) => Promise<void>;
  unmount: () => Promise<void>;
}

const mounted = new Set<Rendered>();

/** Mounts `ui` into a fresh element under `document.body`; `cleanup` unmounts what a test left. */
export async function render(ui: ReactNode): Promise<Rendered> {
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  const rendered: Rendered = {
    container,
    rerender: async (next) => {
      await act(async () => root.render(next));
    },
    unmount: async () => {
      if (!mounted.delete(rendered)) {
        return;
      }
      await act(async () => root.unmount());
      container.remove();
    },
  };
  mounted.add(rendered);
  await rendered.rerender(ui);
  return rendered;
}

/** A component that calls `useHook` and hands each committed result to `onRender`. */
function hookProbe<P, R>(useHook: (props: P) => R, onRender: (value: R) => void) {
  return function HookProbe({ props }: { props: P }) {
    const value = useHook(props);
    useEffect(() => onRender(value));
    return null;
  };
}

/** Runs `useHook` in a component, so a test drives it by props and reads what it returns. */
export async function renderHook<P, R>(
  useHook: (props: P) => R,
  props: P,
  wrap: (ui: ReactNode) => ReactNode = (ui) => ui,
): Promise<RenderedHook<P, R>> {
  const latest: { value?: { current: R } } = {};
  const onRender = (current: R) => {
    latest.value = { current };
  };
  const HookProbe = hookProbe(useHook, onRender);
  const probe = (next: P) => wrap(<HookProbe props={next} />);
  const rendered = await render(probe(props));
  return {
    get current(): R {
      if (latest.value === undefined) {
        throw new Error("the hook has not rendered");
      }
      return latest.value.current;
    },
    rerender: (next) => rendered.rerender(probe(next)),
    unmount: rendered.unmount,
  };
}

export async function cleanup(): Promise<void> {
  for (const rendered of mounted) {
    await rendered.unmount();
  }
}

/** Runs `change` inside `act`, so React applies the updates it causes before the test reads. */
export async function update(change: () => unknown): Promise<void> {
  await act(async () => {
    await change();
  });
}

/** Retries `check` until it stops throwing, letting timers, fetches and React run between tries. */
export async function waitFor(check: () => void, timeoutMs = 2_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    try {
      check();
      return;
    } catch (failure) {
      if (Date.now() > deadline) {
        throw failure;
      }
    }
    await update(() => new Promise((resolve) => setTimeout(resolve, 10)));
  }
}

/** The one button whose text or accessible label is `label`. */
export function button(container: HTMLElement, label: string): HTMLButtonElement {
  const found = [...container.querySelectorAll("button")].filter(
    (candidate) =>
      candidate.textContent?.trim() === label || candidate.getAttribute("aria-label") === label,
  );
  const [only, ...rest] = found;
  if (only === undefined || rest.length > 0) {
    throw new Error(`expected one "${label}" button, found ${found.length}`);
  }
  return only;
}

/** The one input whose accessible label is `label`. */
export function input(container: HTMLElement, label: string): HTMLInputElement {
  const found = [...container.querySelectorAll("input")].filter(
    (candidate) => candidate.getAttribute("aria-label") === label,
  );
  const [only, ...rest] = found;
  if (only === undefined || rest.length > 0) {
    throw new Error(`expected one "${label}" input, found ${found.length}`);
  }
  return only;
}

/** Sets the value the way a browser does, past React's own tracking of it. */
export async function type(field: HTMLInputElement, text: string): Promise<void> {
  await update(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(field, text);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

export async function click(element: HTMLElement): Promise<void> {
  await update(() => element.click());
}

/** A provider with a client of its own that does not retry, so one test's cache never leaks. */
export function withQueries(ui: ReactNode, client = testQueryClient()): ReactNode {
  return <QueryClientProvider client={client}>{ui}</QueryClientProvider>;
}

export function testQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
}

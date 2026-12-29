import { createRoot } from "react-dom/client";
import wasmUrl from "../../cps/sdrmm_cps_web.wasm?url";
import { initTheme } from "../lib/theme";
import { createQueryClient, Root } from "../Root";
import { localFetch } from "./backend";
import { compute } from "./engine";
import { codeplugFile, libraryFile, openFile } from "./files";
import { type Dial, Jobs } from "./jobs";
import { Library } from "./library";
import { type Local, ProgrammerPage } from "./ProgrammerPage";
import { Ports } from "./ports";
import { openTables } from "./tables";
import { transfer } from "./transfer";
import "@fontsource-variable/jetbrains-mono";
import "./style.css";

const NO_SERIAL = "this browser has no Web Serial";

const startWorker = () => new Worker(new URL("./worker.ts", import.meta.url), { type: "module" });

async function start(): Promise<Local> {
  const serial = navigator.serial ?? null;
  const ports = serial === null ? null : new Ports(serial);
  const [module, tables] = await Promise.all([
    WebAssembly.compileStreaming(fetch(wasmUrl)),
    openTables(),
  ]);
  const answer = await compute(module);
  const library = new Library(tables, answer);
  const find = (name: string) => ports?.get(name) ?? Promise.reject(new Error(NO_SERIAL));
  const dial: Dial = (port, call, watcher) =>
    transfer({ module, startWorker }, () => find(port), call, watcher);
  const jobs = new Jobs(library, dial);
  globalThis.fetch = localFetch(
    { compute: answer, library, jobs, ports: ports ?? { list: async () => [] } },
    globalThis.fetch.bind(globalThis),
  );
  void navigator.storage?.persist?.();
  return {
    serial,
    pickPort: () => ports?.pick() ?? Promise.reject(new Error(NO_SERIAL)),
    codeplugFile: (id, keys) => codeplugFile(tables, id, keys),
    libraryFile: () => libraryFile(tables),
    openFile: (text) => openFile(tables, answer, text),
    busy: () => jobs.busy,
  };
}

initTheme();
const rootEl = document.getElementById("root");
if (!rootEl) {
  throw new Error("missing #root element");
}
const root = createRoot(rootEl);
start().then(
  (local) =>
    root.render(
      <Root client={createQueryClient()}>
        <ProgrammerPage local={local} />
      </Root>,
    ),
  (error: unknown) => root.render(<p>{error instanceof Error ? error.message : String(error)}</p>),
);

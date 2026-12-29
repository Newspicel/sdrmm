import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useEffect } from "react";
import { Button } from "../components/BaseControls";
import { ALERT, BTN, BTN_ROW } from "../components/controls";
import { FilePickButton } from "../components/FilePickButton";
import { Popover } from "../components/Popover";
import { CPS_LIBRARY_KEY, CPS_PORTS_KEY } from "../lib/api";
import { CpsPanel } from "../tools/cps/CpsPanel";
import type { Download } from "./files";

/** What the page can do that the server's programmer cannot. */
export interface Local {
  /** Null in a browser without Web Serial. */
  serial: EventTarget | null;
  pickPort: () => Promise<string | null>;
  codeplugFile: (id: number, keys: boolean) => Promise<Download>;
  libraryFile: () => Promise<Download>;
  openFile: (text: string) => Promise<number | null>;
  busy: () => boolean;
}

const SITE = "https://sdrmm.com";
const LINKS = [
  { label: "SDR--", href: SITE },
  { label: "Source", href: "https://github.com/Newspicel/sdrmm" },
  { label: "Imprint", href: `${SITE}/imprint` },
  { label: "Privacy", href: `${SITE}/privacy` },
];

const KEYS_NOTE = "Holds your encryption keys in plain text";

function save({ name, text }: Download): void {
  const url = URL.createObjectURL(new Blob([text], { type: "application/json" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

export function ProgrammerPage({ local }: { local: Local }) {
  useSerialEvents(local.serial);
  useLeaveGuard(local.busy);
  return (
    <div className="flex h-dvh flex-col bg-bg text-ink">
      <header className="flex items-center gap-4 border-b border-line bg-panel px-3 py-2">
        <h1 className="font-mono text-sm font-medium">Radio programmer</h1>
        <span className="flex-1 text-2xs text-ink-faint">Everything stays in this browser</span>
        <nav className="flex gap-3">
          {LINKS.map(({ label, href }) => (
            <a key={href} className="text-xs text-ink-dim hover:text-ink" href={href}>
              {label}
            </a>
          ))}
        </nav>
      </header>
      <main className="flex min-h-0 flex-1 flex-col gap-3 p-3">
        {local.serial === null && (
          <p className={ALERT}>
            This browser cannot reach a radio. Use Chrome or Edge on a computer. Codeplugs still
            open here.
          </p>
        )}
        <div className="min-h-0 flex-1">
          <CpsPanel
            renderPortAction={(onPort) => <ConnectButton local={local} onPort={onPort} />}
            renderLibraryAction={(selected, onSelect) => (
              <Files local={local} selected={selected} onSelect={onSelect} />
            )}
          />
        </div>
      </main>
    </div>
  );
}

function ConnectButton({ local, onPort }: { local: Local; onPort: (port: string) => void }) {
  const queryClient = useQueryClient();
  const connect = useMutation({
    mutationFn: local.pickPort,
    onSuccess: async (port) => {
      await queryClient.invalidateQueries({ queryKey: CPS_PORTS_KEY });
      if (port !== null) {
        onPort(port);
      }
    },
  });
  return (
    <Button
      type="button"
      className={BTN}
      disabled={local.serial === null || connect.isPending}
      title="Asks the browser for the port your radio is on"
      onClick={() => connect.mutate()}
    >
      Connect radio
    </Button>
  );
}

function Files({
  local,
  selected,
  onSelect,
}: {
  local: Local;
  selected: number | null;
  onSelect: (id: number | null) => void;
}) {
  const queryClient = useQueryClient();
  const download = useMutation({
    mutationFn: (make: () => Promise<Download>) => make().then(save),
  });
  const open = useMutation({
    mutationFn: async (files: readonly File[]) => {
      let last: number | null = null;
      for (const file of files) {
        last = await local.openFile(await file.text());
      }
      return last;
    },
    onSuccess: (id) => {
      if (id !== null) {
        onSelect(id);
      }
    },
    onSettled: () => queryClient.invalidateQueries({ queryKey: CPS_LIBRARY_KEY }),
  });
  const choice = (
    close: () => void,
    label: string,
    title: string | undefined,
    make: (() => Promise<Download>) | null,
  ): ReactNode => (
    <Button
      type="button"
      className={BTN_ROW}
      title={title}
      disabled={make === null}
      onClick={() => {
        close();
        if (make !== null) {
          download.mutate(make);
        }
      }}
    >
      {label}
    </Button>
  );
  const codeplug = (keys: boolean) =>
    selected === null ? null : () => local.codeplugFile(selected, keys);
  return (
    <div className="flex gap-1">
      <FilePickButton
        label="Open file"
        title="Adds a downloaded codeplug or library to this one"
        accept=".json,application/json"
        multiple
        compact={false}
        pending={open.isPending}
        onPick={(files) => open.mutate(files)}
      />
      <Popover label="Download" triggerClass={BTN} width="w-56" padded={false}>
        {(close) => (
          <div className="flex flex-col gap-1 p-1">
            {choice(close, "Codeplug", KEYS_NOTE, codeplug(true))}
            {choice(close, "Codeplug without keys", undefined, codeplug(false))}
            {choice(close, "Whole library", KEYS_NOTE, local.libraryFile)}
          </div>
        )}
      </Popover>
    </div>
  );
}

/** Follows radios as they are plugged in, pulled out or restart. */
function useSerialEvents(serial: EventTarget | null): void {
  const queryClient = useQueryClient();
  useEffect(() => {
    if (serial === null) {
      return;
    }
    const refresh = () => void queryClient.invalidateQueries({ queryKey: CPS_PORTS_KEY });
    serial.addEventListener("connect", refresh);
    serial.addEventListener("disconnect", refresh);
    return () => {
      serial.removeEventListener("connect", refresh);
      serial.removeEventListener("disconnect", refresh);
    };
  }, [serial, queryClient]);
}

/** Closing the page mid-write would leave the radio half written. */
function useLeaveGuard(busy: () => boolean): void {
  useEffect(() => {
    const guard = (event: BeforeUnloadEvent) => {
      if (busy()) {
        event.preventDefault();
      }
    };
    window.addEventListener("beforeunload", guard);
    return () => window.removeEventListener("beforeunload", guard);
  }, [busy]);
}

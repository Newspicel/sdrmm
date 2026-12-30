import type { Codeplug, CodeplugCounts, RadioModelDescriptor } from "../lib/types";
import type { Compute, Crew } from "../programmer/engine";
import type { Rows, Table, Tables } from "../programmer/tables";

/** The browser's tables, kept in memory. */
export function memoryTables(): Tables {
  const rows = new Map<Table, Map<number, unknown>>();
  const of = (table: Table) => {
    const held = rows.get(table) ?? new Map<number, unknown>();
    rows.set(table, held);
    return held;
  };
  return {
    all: async <T extends Table>(table: T) => structuredClone([...of(table).values()]) as Rows[T][],
    get: async <T extends Table>(table: T, id: number) =>
      structuredClone(of(table).get(id)) as Rows[T] | undefined,
    apply: async (changes) => {
      for (const change of changes) {
        if ("put" in change) {
          of(change.table).set(change.put.id, structuredClone(change.put));
        } else {
          of(change.table).delete(change.remove);
        }
      }
    },
  };
}

export const VERSION = 1;

export function codeplug(content: Partial<Codeplug> = {}): Codeplug {
  return { version: VERSION, ...content };
}

function counts(content: Codeplug): CodeplugCounts {
  return {
    channels: content.channels?.length ?? 0,
    zones: content.zones?.length ?? 0,
    contacts: content.contacts?.length ?? 0,
    keys: content.keys?.length ?? 0,
  } as CodeplugCounts;
}

const REPORT = { target_model_id: "rt4d", entries: [] };

function state({ shared, radios }: Crew, index: number) {
  if (shared === null) {
    return "no_codeplug";
  }
  const written = radios[index]?.written;
  return written === JSON.stringify(shared) ? "current" : written == null ? "new" : "behind";
}

/** Answers like the module, with no model rules of its own. */
export const fakeCompute = ((op: string, input: never) => {
  const {
    codeplug: content,
    model_id,
    crew,
    source,
    ports,
  } = input as {
    codeplug: Codeplug;
    model_id: string;
    crew: Crew;
    source: Codeplug;
    ports: { port: string }[];
  };
  switch (op) {
    case "models":
      return {
        models: ["rt4d", "d890uv"].map(
          (id) =>
            ({
              id,
              model: id,
              limits: { features: {} },
              settings: { sections: [] },
            }) as unknown as RadioModelDescriptor,
        ),
      };
    case "ports":
      return { ports, ignored_ports: [] };
    case "check":
      if (content.version !== VERSION || model_id === "nothing") {
        throw new Error("not a codeplug this version reads");
      }
      return counts(content);
    case "convert":
      return { codeplug: content, report: REPORT };
    case "merge":
      return { codeplug: { ...content, zones: source.zones }, report: REPORT };
    case "states":
      return crew.radios.map((_, index) => state(crew, index));
    case "share":
      return { codeplug: crew.shared, report: REPORT };
    default:
      throw new Error(op);
  }
}) as unknown as Compute;

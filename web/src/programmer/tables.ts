import type { Codeplug, CpsCodeplugInfo, CpsDevice, CpsUser } from "../lib/types";

/** A codeplug as stored; the image is what the radio handed over with it. */
export interface CodeplugRow extends CpsCodeplugInfo {
  codeplug: Codeplug;
}

export interface DeviceRow extends CpsDevice {
  /** The codeplug last written to it, as JSON. */
  written?: string;
}

export interface GroupRow {
  id: number;
  name: string;
  codeplug_id?: number | null;
  device_ids: number[];
  created_at: string;
}

export interface ImageRow {
  id: number;
  image: Uint8Array<ArrayBuffer>;
}

export interface Rows {
  users: CpsUser;
  devices: DeviceRow;
  codeplugs: CodeplugRow;
  images: ImageRow;
  groups: GroupRow;
}

export type Table = keyof Rows;

export type Change =
  { [T in Table]: { table: T; put: Rows[T] } }[Table] | { table: Table; remove: number };

export interface Tables {
  all<T extends Table>(table: T): Promise<Rows[T][]>;
  get<T extends Table>(table: T, id: number): Promise<Rows[T] | undefined>;
  /** Makes every change or none. */
  apply(changes: readonly Change[]): Promise<void>;
}

const NAME = "sdrmm-cps";
const VERSION = 1;
const TABLES: readonly Table[] = ["users", "devices", "codeplugs", "images", "groups"];

function settled<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error("the browser storage failed"));
  });
}

export async function openTables(factory: IDBFactory = indexedDB): Promise<Tables> {
  const opening = factory.open(NAME, VERSION);
  opening.onupgradeneeded = () => {
    for (const table of TABLES) {
      opening.result.createObjectStore(table, { keyPath: "id" });
    }
  };
  const db = await settled(opening);
  return {
    all: (table) => settled(db.transaction(table).objectStore(table).getAll()),
    get: (table, id) => settled(db.transaction(table).objectStore(table).get(id)),
    apply: (changes) =>
      new Promise((resolve, reject) => {
        const names = [...new Set(changes.map((change) => change.table))];
        if (names.length === 0) {
          resolve();
          return;
        }
        const work = db.transaction(names, "readwrite", { durability: "strict" });
        work.oncomplete = () => resolve();
        work.onabort = () => reject(work.error ?? new Error("the browser storage is full"));
        for (const change of changes) {
          const store = work.objectStore(change.table);
          if ("put" in change) {
            store.put(change.put);
          } else {
            store.delete(change.remove);
          }
        }
      }),
  };
}

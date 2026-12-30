import type { LucideIcon } from "lucide-react";
import { Trash2 } from "lucide-react";
import type { ReactNode } from "react";
import { ConfirmButton } from "../../components/ConfirmButton";
import { LABEL } from "../../components/controls";
import { SearchableSelect } from "../../components/SearchableSelect";
import { CommitField } from "./CommitField";

const NONE = "";

export const REMOVE_ICON: LucideIcon = Trash2;

export const TOOLBAR =
  "flex shrink-0 flex-wrap items-center gap-2 border-b border-line px-3 py-1.5";

/** A list with the picked entry's fields beside it, or under it where it is narrow. */
export function ListAndEntry({ list, entry }: { list: ReactNode; entry: ReactNode }) {
  return (
    <div className="@container flex min-h-0 flex-1 flex-col">
      <div className="flex min-h-0 flex-1 flex-col @2xl:flex-row">
        <div className="flex min-h-0 min-w-0 flex-1 flex-col">{list}</div>
        <aside
          aria-label="Picked entry"
          className="flex max-h-1/2 shrink-0 flex-col overflow-auto border-t border-line bg-panel @2xl:max-h-none @2xl:w-80 @2xl:border-t-0 @2xl:border-l"
        >
          {entry}
        </aside>
      </div>
    </div>
  );
}

/** How many of what the radio holds are used. */
export function Used({ count, most }: { count: number; most: number | undefined }) {
  return (
    <span
      className="ml-auto font-mono text-2xs text-ink-faint"
      title="Used of what the radio holds"
    >
      {count} of {most ?? "–"}
    </span>
  );
}

export function EntryName({
  name,
  onRename,
  onRemove,
  locked,
}: {
  name: string;
  onRename: (text: string) => void;
  onRemove: () => void;
  /** Why it cannot go. */
  locked?: string;
}) {
  return (
    <div className="flex items-end gap-1 border-b border-line p-3">
      <div className="min-w-0 flex-1">
        <Labelled name="Name">
          <CommitField label="Name" className="w-full" value={name} onCommit={onRename} />
        </Labelled>
      </div>
      <div className="flex h-7 items-center">
        <ConfirmButton
          label="Remove"
          size="icon"
          icon={REMOVE_ICON}
          disabled={locked !== undefined}
          title={locked}
          onConfirm={onRemove}
        />
      </div>
    </div>
  );
}

export function FieldGroup({ name, children }: { name: string; children: ReactNode }) {
  return (
    <section className="border-b border-line p-3" aria-label={name}>
      <h4 className="mb-2 text-xs font-semibold text-ink">{name}</h4>
      <div className="grid grid-cols-2 gap-x-2 gap-y-2.5">{children}</div>
    </section>
  );
}

export function Labelled({ name, children }: { name: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <span className={LABEL}>{name}</span>
      {children}
    </div>
  );
}

export function PickEntry({
  label,
  value,
  names,
  onChange,
}: {
  label: string;
  value: string | null | undefined;
  names: readonly string[];
  onChange: (name: string | null) => void;
}) {
  return (
    <Labelled name={label}>
      <SearchableSelect
        label={label}
        className="w-full"
        value={value ?? NONE}
        options={[
          { value: NONE, label: "None" },
          ...names.map((name) => ({ value: name, label: name })),
        ]}
        onChange={(name) => onChange(name === NONE ? null : name)}
      />
    </Labelled>
  );
}

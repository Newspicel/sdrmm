import { useState } from "react";
import { Input } from "../../components/BaseControls";
import { FIELD } from "../../components/controls";

/** A field that hands its text on when left or on Enter, and shows `value` again after. */
export function CommitField({
  label,
  value,
  onCommit,
  className = "w-28",
  look = FIELD,
  secret = false,
  disabled = false,
  placeholder,
}: {
  label: string;
  value: string;
  onCommit: (text: string) => void;
  className?: string;
  look?: string;
  secret?: boolean;
  disabled?: boolean;
  placeholder?: string;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const commit = () => {
    if (draft !== null && draft !== value) {
      onCommit(draft);
    }
    setDraft(null);
  };
  return (
    <Input
      className={`${look} ${className}`}
      type={secret ? "password" : "text"}
      autoComplete="off"
      aria-label={label}
      placeholder={placeholder}
      value={draft ?? value}
      disabled={disabled}
      onChange={(event) => setDraft(event.target.value)}
      onBlur={commit}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          commit();
        }
      }}
    />
  );
}

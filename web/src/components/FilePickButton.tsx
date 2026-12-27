import { Upload } from "lucide-react";
import { useRef } from "react";
import { Button, Input } from "./BaseControls";
import { BTN, ICON_BTN } from "./controls";
import { Icon } from "./Icon";

/** Picks files from this computer: an icon alone where there is no room for words. */
export function FilePickButton({
  label,
  title,
  accept,
  multiple = false,
  compact,
  pending,
  onPick,
}: {
  label: string;
  title: string;
  accept: string;
  multiple?: boolean;
  compact: boolean;
  pending: boolean;
  onPick: (files: readonly File[]) => void;
}) {
  const picker = useRef<HTMLInputElement>(null);
  return (
    <>
      <Input
        ref={picker}
        type="file"
        aria-label={`${label}: files`}
        className="hidden"
        multiple={multiple}
        accept={accept}
        onChange={(event) => {
          onPick([...(event.target.files ?? [])]);
          event.target.value = "";
        }}
      />
      <Button
        type="button"
        className={compact ? ICON_BTN : BTN}
        aria-label={label}
        title={title}
        disabled={pending}
        onClick={() => picker.current?.click()}
      >
        <Icon glyph={Upload} />
        {!compact && <span className="ml-1">{pending ? "Uploading…" : label}</span>}
      </Button>
    </>
  );
}

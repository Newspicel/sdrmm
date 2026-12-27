import { X } from "lucide-react";
import { useState } from "react";
import type { BandPlan } from "../lib/types";
import { Button, Form, Input } from "./BaseControls";
import { BTN_SM, FIELD } from "./controls";
import { SettingChip } from "./face/Chips";
import { Icon } from "./Icon";
import { channelName, formatMhz, mergeHz, parseFrequencies, withoutHz } from "./scanner";

export function FrequencyListChip({
  label,
  title,
  values,
  plan,
  addable = false,
  onChange,
}: {
  label: string;
  title: string;
  values: readonly number[];
  plan: BandPlan | null;
  addable?: boolean;
  onChange: (next: number[]) => void;
}) {
  return (
    <SettingChip
      label={label}
      value={values.length === 0 ? "none" : String(values.length)}
      quiet={values.length === 0}
      title={title}
    >
      {() => (
        <div className="flex flex-col gap-1">
          <ul className="flex max-h-48 flex-col overflow-y-auto font-mono text-xs">
            {values.map((hz) => (
              <li key={hz} className="flex items-center justify-between gap-2">
                <span>
                  {formatMhz(hz)} {channelName(plan, hz)}
                </span>
                <Button
                  type="button"
                  className={`${BTN_SM} hover:text-danger`}
                  aria-label={`Remove ${formatMhz(hz)}`}
                  onClick={() => onChange(withoutHz(values, hz))}
                >
                  <Icon glyph={X} size={12} />
                </Button>
              </li>
            ))}
          </ul>
          {addable && <AddFrequencies label={label} values={values} onChange={onChange} />}
        </div>
      )}
    </SettingChip>
  );
}

function AddFrequencies({
  label,
  values,
  onChange,
}: {
  label: string;
  values: readonly number[];
  onChange: (next: number[]) => void;
}) {
  const [text, setText] = useState("");
  const added = parseFrequencies(text);
  const invalid = text.trim() !== "" && added === null;
  const list = label.toLowerCase();
  return (
    <Form
      className="flex items-center gap-1"
      onSubmit={(event) => {
        event.preventDefault();
        if (added !== null) {
          onChange(mergeHz(values, added));
          setText("");
        }
      }}
    >
      <Input
        className={`${FIELD} min-w-0 flex-1 tabular-nums ${invalid ? "border-danger" : ""}`}
        aria-label={`Add ${list}`}
        aria-invalid={invalid}
        placeholder="MHz"
        title="One or more, split by spaces"
        value={text}
        onChange={(event) => setText(event.target.value)}
      />
      <Button
        type="submit"
        className={BTN_SM}
        aria-label={`Add to ${list}`}
        disabled={added === null}
      >
        Add
      </Button>
      <Button
        type="button"
        className={`${BTN_SM} hover:text-danger`}
        aria-label={`Clear ${list}`}
        disabled={values.length === 0}
        onClick={() => onChange([])}
      >
        Clear
      </Button>
    </Form>
  );
}

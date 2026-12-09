import { GraduationCap } from "lucide-react";
import { useState } from "react";
import { Button, Form, Input } from "../components/BaseControls";
import { BTN, BTN_PRIMARY, FIELD } from "../components/controls";
import { Icon } from "../components/Icon";
import { MAX_NAME_LEN } from "../lib/limits";

import { DEFAULT_WORKSPACE_NAME, workspaceName } from "./workspaceName";

export function WorkspaceStart({
  onCreate,
  onStartLesson,
}: {
  onCreate: (name: string) => void;
  onStartLesson?: () => void;
}) {
  const [typed, setTyped] = useState("");

  return (
    <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-3">
      <Form
        className="flex items-center gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          onCreate(workspaceName(typed));
          setTyped("");
        }}
      >
        <Input
          autoFocus
          className={`${FIELD} w-56`}
          aria-label="Name for the new workspace"
          placeholder={DEFAULT_WORKSPACE_NAME}
          maxLength={MAX_NAME_LEN}
          value={typed}
          onChange={(event) => setTyped(event.target.value)}
        />
        <Button type="submit" className={BTN_PRIMARY}>
          Create a workspace
        </Button>
      </Form>
      {onStartLesson !== undefined && (
        <Button type="button" className={BTN} onClick={onStartLesson}>
          <Icon glyph={GraduationCap} />
          Start a lesson
        </Button>
      )}
    </div>
  );
}

import { useMutation } from "@tanstack/react-query";
import { useMemo } from "react";
import { Button } from "../../components/BaseControls";
import { listItem } from "../../components/controls";
import { liveRow } from "../../components/decoderLog";
import { nodeAction } from "../../lib/api";
import { useMessageDrafts } from "../../lib/messageDrafts";
import { clearAction, flagAction } from "../../lib/refusals";
import { useSinkFeed } from "../../lib/sinks";
import type { DecodedRecord, EventKind } from "../../lib/types";

const ANSWER_ACTION = "Answer";
const ANSWER_ROWS = 100;

/** The newest decodes of the kinds an encoder answers, each once, by a key that stays with it. */
function answerable(
  records: readonly DecodedRecord[],
  answers: readonly EventKind[],
): [string, DecodedRecord][] {
  const rows = new Map<string, DecodedRecord>();
  for (const record of records) {
    if (rows.size === ANSWER_ROWS) {
      break;
    }
    if (answers.includes(record.event.kind)) {
      rows.set(liveRow(record).key, record);
    }
  }
  return [...rows];
}

/**
 * Picking a decode fills in the message, unless the operator or a later pick changed it since.
 * Sending it stays the operator's own press.
 */
export function AnswerList({ node, answers }: { node: string; answers: readonly EventKind[] }) {
  const { records } = useSinkFeed(node);
  const rows = useMemo(() => answerable(records, answers), [records, answers]);
  const draft = useMessageDrafts((held) => held.draft);
  const answer = useMutation({
    mutationFn: (record: DecodedRecord) => nodeAction(node, { action: "answer", with: record }),
  });
  const pick = (record: DecodedRecord) => {
    const blank = {};
    draft(node, blank);
    answer.mutate(record, {
      onSuccess: (acted) => {
        clearAction(node, ANSWER_ACTION);
        const untouched = useMessageDrafts.getState().byNode[node] === blank;
        if (acted.result === "answered" && untouched) {
          draft(node, acted.with.message ?? {});
        }
      },
      onError: (error: Error) => flagAction(node, ANSWER_ACTION, error),
    });
  };
  return (
    <ul
      aria-label="Decodes to answer"
      className="flex h-40 flex-col overflow-y-auto rounded-control border border-line bg-well py-1"
    >
      {rows.map(([key, record]) => (
        <li key={key}>
          <Button
            type="button"
            className={listItem(record === answer.variables, false)}
            title="Fills in the reply"
            onClick={() => pick(record)}
          >
            <span className="truncate">{record.view?.summary}</span>
          </Button>
        </li>
      ))}
    </ul>
  );
}

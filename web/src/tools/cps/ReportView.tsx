import { X } from "lucide-react";
import { useState } from "react";
import { Button } from "../../components/BaseControls";
import { ICON_BTN_SM, LABEL, TABLE_CELL } from "../../components/controls";
import { Icon } from "../../components/Icon";
import type { ConversionReport } from "../../lib/types";
import { countsLine, groupIssues, issueLine, reportSummary } from "./cps";

const TONE = {
  dropped: "text-danger",
  adjusted: "text-warn",
  note: "text-ink-dim",
} as const;

export function ReportView({ report }: { report: ConversionReport | null }) {
  const [closed, setClosed] = useState<ConversionReport | null>(null);
  if (report === null || report === closed) {
    return null;
  }
  const groups = groupIssues(report);
  return (
    <section className="flex max-h-56 shrink-0 flex-col gap-2 overflow-auto border-b border-line bg-panel-2 px-3 py-2">
      <header className="flex items-center gap-3">
        <h4 className="text-xs font-semibold text-ink">{reportSummary(report)}</h4>
        <span className={LABEL}>Fit for {report.target_model}</span>
        <span className="flex-1" />
        <Button
          type="button"
          className={ICON_BTN_SM}
          aria-label="Close report"
          title="Close report"
          onClick={() => setClosed(report)}
        >
          <Icon glyph={X} size={12} />
        </Button>
      </header>
      <p className="font-mono text-2xs text-ink-dim">{countsLine(report)}</p>
      {groups.map((group) => (
        <div key={group.severity} className="flex flex-col gap-0.5">
          <h5 className={`${LABEL} ${TONE[group.severity]}`}>
            {group.label} ({group.issues.length})
          </h5>
          <ul className="flex flex-col">
            {group.issues.slice(0, 40).map((issue) => (
              <li key={issueLine(issue)} className={`${TABLE_CELL} text-ink-dim`}>
                {issueLine(issue)}
              </li>
            ))}
            {group.issues.length > 40 && (
              <li className={`${TABLE_CELL} text-ink-faint`}>
                and {group.issues.length - 40} more
              </li>
            )}
          </ul>
        </div>
      ))}
    </section>
  );
}

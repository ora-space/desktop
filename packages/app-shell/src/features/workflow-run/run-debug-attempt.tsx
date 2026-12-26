import { useState } from "react";
import { useTranslation } from "react-i18next";
import { localizeContractError } from "../../i18n/contract-error";
import { useWorkflowDebugAttempt } from "../../state/data/workflow-runs";
import { RunStatusBadge } from "./run-status-mark";
import { RunSelectableText, RunTextBlock } from "./run-text";

/** Read the immutable dispatch configuration only when the user opens this exact attempt. */
export function RunDebugAttempt({
  runId,
  nodeRunId,
}: {
  runId: string;
  nodeRunId: string;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return (
    <details
      className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/60 px-3 py-2 text-xs"
      onToggle={(event) => setOpen(event.currentTarget.open)}
    >
      <summary className="cursor-pointer break-all font-mono text-[11.5px] font-medium text-foreground/85 hover:text-foreground">
        {t("workflowRun.debug.attempt", { id: nodeRunId })}
      </summary>
      {open && <AttemptFacts runId={runId} nodeRunId={nodeRunId} />}
    </details>
  );
}

function AttemptFacts({
  runId,
  nodeRunId,
}: {
  runId: string;
  nodeRunId: string;
}) {
  const { t } = useTranslation();
  const query = useWorkflowDebugAttempt(runId, nodeRunId);
  const attempt = query.data;
  return (
    <div className="mt-2 space-y-2 border-t border-border/50 pt-2 text-xs">
      {query.isPending && (
        <p role="status" className="text-muted-foreground">
          {t("workflowRun.loading")}
        </p>
      )}
      {query.error && (
        <p
          role="alert"
          className="rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/5 px-2.5 py-1.5 text-destructive"
        >
          {localizeContractError(query.error, t)}
        </p>
      )}
      {attempt && (
        <>
          <RunStatusBadge
            status={
              attempt.status === "failedHandled"
                ? "failed_handled"
                : attempt.status
            }
            quiet
          />
          {attempt.superseded && (
            <p className="text-[11.5px] text-muted-foreground">
              {t("workflowRun.debug.superseded")} {attempt.retiredByOperationId}
            </p>
          )}
          {attempt.revision !== null && (
            <p className="text-[11.5px] tabular-nums text-muted-foreground">
              {t("workflowRun.debug.attemptRevision", {
                revision: attempt.revision,
              })}
            </p>
          )}
          <p className="text-[11px] font-medium text-muted-foreground">
            {t("workflowRun.debug.recordedConfig")}
          </p>
          {attempt.configuration === null ? (
            <p className="text-[11.5px] text-muted-foreground">
              {t("workflowRun.debug.unrecorded")}
            </p>
          ) : (
            <RunTextBlock
              label={t("workflowRun.debug.recordedConfig")}
              showLabel={false}
              text={JSON.stringify(attempt.configuration, null, 2)}
              className="max-h-80 rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] p-2.5 font-mono text-[11px] leading-5"
            />
          )}
          {attempt.selectedBranch !== null && (
            <p className="text-[11.5px] text-muted-foreground">
              {t("workflowRun.debug.selectedBranch", {
                branch: attempt.selectedBranch,
              })}
            </p>
          )}
          {attempt.output !== null && (
            <RunTextBlock
              label={t("workflowRun.inspector.output")}
              text={attempt.output}
              className="max-h-80 rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] p-2.5 font-mono text-[11px] leading-5"
            />
          )}
          {attempt.error && (
            <RunSelectableText className="whitespace-pre-wrap break-words rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/5 px-2.5 py-2 text-[11.5px] text-destructive">
              {attempt.error}
            </RunSelectableText>
          )}
        </>
      )}
    </div>
  );
}

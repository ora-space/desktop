import { useTranslation } from "react-i18next";
import type { WorkflowNodeHandoff } from "@ora/workflow-runtime";
import { RunSelectableText, RunTextBlock } from "./run-text";

/**
 * Read-only handoff projection: renders only the persisted `payload.handoff` fact and never reads
 * session history or recomputes workspace state.
 */
export function RunActHandoff({ handoff }: { handoff?: WorkflowNodeHandoff }) {
  const { t } = useTranslation();
  if (handoff === undefined) {
    return (
      <div data-testid="run-handoff-missing" className="space-y-1.5">
        <p className="text-xs font-medium">
          {t("workflowRun.handoff.missingTitle")}
        </p>
        <p className="text-[11px] leading-5 text-muted-foreground">
          {t("workflowRun.handoff.missing")}
        </p>
      </div>
    );
  }
  if (handoff.status === "unsupported") {
    return (
      <div data-testid="run-handoff-unsupported" className="space-y-2">
        <Meta label={t("workflowRun.handoff.statusLabel")}>
          {t("workflowRun.handoff.status.unsupported")}
        </Meta>
        <Meta label={t("workflowRun.handoff.agentLabel")}>
          {handoff.agentCli}
        </Meta>
        <p className="text-[11px] leading-5 text-muted-foreground">
          {t("workflowRun.handoff.unsupported")}
        </p>
      </div>
    );
  }
  if (handoff.status === "missing") {
    return (
      <div data-testid="run-handoff-missing" className="space-y-2">
        <Meta label={t("workflowRun.handoff.statusLabel")}>
          {t("workflowRun.handoff.status.missing")}
        </Meta>
        <Meta label={t("workflowRun.handoff.agentLabel")}>
          {handoff.agentCli}
        </Meta>
        <Meta label={t("workflowRun.handoff.attemptLabel")}>
          {String(handoff.attempt)}
        </Meta>
        <p className="text-[11px] leading-5 text-muted-foreground">
          {t("workflowRun.handoff.missing")}
        </p>
        {handoff.excludedReason !== undefined && (
          <p className="text-[11px] text-muted-foreground">
            {t("workflowRun.handoff.excluded", {
              reason: handoff.excludedReason,
            })}
          </p>
        )}
      </div>
    );
  }
  const sections = handoff.sections;
  return (
    <div data-testid="run-handoff-submitted" className="space-y-3">
      <Meta label={t("workflowRun.handoff.statusLabel")}>
        {t("workflowRun.handoff.status.submitted")}
      </Meta>
      <Meta label={t("workflowRun.handoff.agentLabel")}>
        {handoff.agentCli}
      </Meta>
      <Meta label={t("workflowRun.handoff.attemptLabel")}>
        {String(handoff.attempt)}
      </Meta>
      {handoff.storage !== undefined && (
        <Meta label={t("workflowRun.handoff.storageLabel")}>
          {t(`workflowRun.handoff.storage.${handoff.storage}`)}
        </Meta>
      )}
      {handoff.chars !== undefined && (
        <Meta label={t("workflowRun.handoff.charsLabel")}>
          {String(handoff.chars)}
        </Meta>
      )}
      {handoff.spillPath !== undefined && (
        <div className="space-y-1">
          <p className="text-[11px] font-medium text-muted-foreground">
            {t("workflowRun.handoff.pathLabel")}
          </p>
          <RunSelectableText className="break-all font-mono text-[11px]">
            {handoff.spillPath}
          </RunSelectableText>
        </div>
      )}
      {sections !== undefined && (
        <div className="space-y-2">
          {(
            [
              ["decisions", sections.decisions],
              ["verified", sections.verified],
              ["deadEnds", sections.deadEnds],
              ["assumptions", sections.assumptions],
            ] as const
          ).map(([key, value]) => (
            <RunTextBlock
              key={key}
              label={t(`workflowRun.handoff.section.${key}`)}
              text={value}
              className="max-h-64 text-[11px] leading-5"
            />
          ))}
        </div>
      )}
      {handoff.variableValue !== undefined && (
        <details className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/60 px-3 py-2">
          <summary className="cursor-pointer text-[11.5px] font-medium text-foreground/85 hover:text-foreground">
            {t("workflowRun.handoff.variableLabel")}
          </summary>
          <RunTextBlock
            label={t("workflowRun.handoff.variableLabel")}
            showLabel={false}
            text={handoff.variableValue}
            className="mt-2 max-h-64 font-mono text-[11px] leading-5"
          />
        </details>
      )}
      {handoff.excludedReason !== undefined && (
        <p className="text-[11px] text-muted-foreground">
          {t("workflowRun.handoff.excluded", {
            reason: handoff.excludedReason,
          })}
        </p>
      )}
    </div>
  );
}

function Meta({
  label,
  children,
}: {
  label: string;
  children: React.ReactNode;
}) {
  return (
    <p className="text-[11px] text-muted-foreground">
      <span className="font-medium text-foreground">{label}: </span>
      {children}
    </p>
  );
}

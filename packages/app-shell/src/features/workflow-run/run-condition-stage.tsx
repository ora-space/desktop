import { useTranslation } from "react-i18next";
import { IconCheck } from "@tabler/icons-react";
import { cn } from "@ora/ui";
import { resolveConditionCases } from "@ora/workflow-mock";
import type {
  GraphWorkflowNodeState,
  WorkflowNodeData,
} from "@ora/workflow-runtime";
import {
  conditionBranchesSummary,
  createWorkflowSummaryLabels,
} from "../workflow-node-chrome";
import { RunSelectableText } from "./run-text";

const CONDITION_SECTION_CLASS =
  "rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/70 px-4 py-3";
const CONDITION_LABEL_CLASS = "text-[11.5px] font-medium text-muted-foreground";

/** Conditions route execution; their scheduler decisions are not Agent output or instructions. */
export function RunConditionStage({
  data,
  state,
}: {
  data: WorkflowNodeData;
  state: GraphWorkflowNodeState;
}) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage === "en-US" ? "en-US" : "zh-CN";
  const labels = createWorkflowSummaryLabels(locale);
  const cases = resolveConditionCases(data);
  const selected =
    state.status === "succeeded" ? state.selectedBranchId : undefined;
  return (
    <div className="space-y-3">
      <section className={CONDITION_SECTION_CLASS}>
        <h3 className={CONDITION_LABEL_CLASS}>
          {t("workflowRun.conditionView.conditions")}
        </h3>
        <ol className="mt-2.5 space-y-2 text-[13px]">
          {cases.map((branch, index) => {
            const matched = selected === branch.id;
            return (
              <li
                key={branch.id}
                className={cn(
                  "rounded-[var(--wf-radius-control)] border px-3 py-2.5 transition-colors",
                  matched
                    ? "border-emerald-500/40 bg-emerald-500/10"
                    : "border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)]/75",
                )}
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-xs font-semibold text-foreground">
                    {index === 0 ? "IF" : "ELSE IF"} · {branch.id}
                  </span>
                  {matched && (
                    <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/15 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
                      <IconCheck className="size-3" aria-hidden="true" />
                      {t("workflowRun.conditionView.matched")}
                    </span>
                  )}
                </div>
                <RunSelectableText className="mt-1 whitespace-pre-wrap break-words font-mono text-xs leading-5 text-foreground/90">
                  {conditionBranchesSummary(
                    { ...data, cases: [branch], conditionCases: [branch] },
                    labels,
                    locale,
                  )}
                </RunSelectableText>
              </li>
            );
          })}
          {cases.length === 0 && (
            <li className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)]/75 px-3 py-2.5">
              <RunSelectableText className="font-mono text-xs">
                {data.condition ?? "—"}
              </RunSelectableText>
            </li>
          )}
          <li
            className={cn(
              "rounded-[var(--wf-radius-control)] border px-3 py-2.5 transition-colors",
              selected === "else"
                ? "border-emerald-500/40 bg-emerald-500/10"
                : "border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)]/75",
            )}
          >
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-semibold text-foreground">
                ELSE
              </span>
              {selected === "else" && (
                <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/15 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
                  <IconCheck className="size-3" aria-hidden="true" />
                  {t("workflowRun.conditionView.matched")}
                </span>
              )}
            </div>
            <p className="mt-1 text-xs text-muted-foreground">
              {t("workflowRun.conditionView.else")}
            </p>
          </li>
        </ol>
      </section>
      <section className={CONDITION_SECTION_CLASS}>
        <h3 className={CONDITION_LABEL_CLASS}>
          {t("workflowRun.conditionView.result")}
        </h3>
        <p className="mt-1.5 text-[13px] font-medium text-foreground/90">
          {selected !== undefined
            ? t("workflowRun.conditionView.selected", {
                branch: selected === "else" ? "ELSE" : selected,
              })
            : t(
                state.status === "succeeded"
                  ? "workflowRun.conditionView.unavailable"
                  : state.status === "inactive" || state.status === "idle"
                    ? "workflowRun.theater.notRunThisRound"
                    : state.status === "failed"
                      ? "workflowRun.conditionView.failed"
                      : state.status === "cancelled"
                        ? "workflowRun.conditionView.cancelled"
                        : "workflowRun.conditionView.pending",
              )}
        </p>
        {state.errorMessage && (
          <RunSelectableText className="mt-2 rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/5 px-3 py-2 text-xs text-destructive">
            {state.errorMessage}
          </RunSelectableText>
        )}
      </section>
    </div>
  );
}

import { useTranslation } from "react-i18next";
import { IconChevronRight } from "@tabler/icons-react";
import { cn } from "@ora/ui";
import { createMockWorkflowNodeType } from "@ora/workflow-mock";
import { getNodeMetadata } from "../workflow-node-chrome";
import { RunInspectorToggle } from "./run-inspector-toggle";
import type {
  GraphWorkflowRound,
  GraphWorkflowRun,
} from "@ora/workflow-runtime";
import { RunStatusBadge } from "./run-status-mark";
import { runStatusTone } from "./run-status-style";
import { formatWorkflowNodeOutput } from "./format-node-output";
import { RunSelectableText, RunTextBlock } from "./run-text";
import { loopRoundOutcome } from "./loop-round-state";
import { projectRunPathStructure } from "./run-path-structure";

/** Shows committed outputs for one selected scope; live session text stays in the chat dock. */
export function RunLoopStage({
  run,
  loopId,
  round,
  showResult,
  onFocusNode,
  inspectorOpen,
  onToggleInspector,
}: {
  run: GraphWorkflowRun;
  loopId: string;
  round?: GraphWorkflowRound;
  showResult: boolean;
  onFocusNode: (nodeId: string) => void;
  inspectorOpen: boolean;
  onToggleInspector: () => void;
}) {
  const { i18n, t } = useTranslation();
  const locale = i18n.resolvedLanguage === "en-US" ? "en-US" : "zh-CN";
  const loop = run.definitionSnapshot.nodes.find((node) => node.id === loopId);
  const parent = run.nodeStates[loopId];
  const stage = projectRunPathStructure(run.definitionSnapshot).find(
    (stage) => stage.nodeId === loopId,
  );
  const members =
    stage?.type === "region"
      ? stage.phases.flatMap((phase) => phase.nodeIds)
      : [];
  const metadata = getNodeMetadata("loop");
  const Icon = metadata.icon;
  const kindLabel = createMockWorkflowNodeType("loop", locale).label;
  const displayStatus = showResult
    ? (parent?.status ?? "idle")
    : (round?.status ?? "idle");
  const tone = runStatusTone(displayStatus);
  const reason =
    parent?.stopReason === "loop_max_iterations"
      ? "workflowRun.loopView.maxIterations"
      : parent?.stopReason === "loop_exit"
        ? "workflowRun.loopView.exit"
        : parent?.stopReason === "loop_succeeded"
          ? "workflowRun.loopView.condition"
          : parent?.status === "failed"
            ? "workflowRun.loopView.failed"
            : parent?.status === "cancelled"
              ? "workflowRun.loopView.cancelled"
              : "workflowRun.loopView.resultPending";
  const hasResultBody = Boolean(
    parent?.errorMessage ||
    (parent?.status === "succeeded" && parent.output?.summary !== undefined),
  );
  const hasBody = showResult
    ? hasResultBody
    : round !== undefined && members.length > 0;
  return (
    <section
      className={cn(
        "rounded-[var(--wf-radius-container)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] shadow-[var(--wf-shadow-card)] ring-1",
        tone.ring,
      )}
      aria-label={t(
        showResult
          ? "workflowRun.loopView.result"
          : "workflowRun.loopView.overview",
      )}
    >
      <div
        className={cn(
          "flex items-start gap-3.5 px-5 pt-4",
          hasBody ? "pb-3" : "pb-4",
        )}
      >
        <span
          className={cn(
            "flex size-10 shrink-0 items-center justify-center rounded-[10px]",
            metadata.tone,
          )}
        >
          <Icon className="size-5" stroke={1.85} />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <h2 className="min-w-0 truncate font-sans text-[15px] leading-[1.35] font-semibold tracking-[-0.015em]">
              {loop?.data.title} ·{" "}
              {showResult
                ? t("workflowRun.loopView.result")
                : round
                  ? t("workflowRun.loopRounds.round", {
                      round: round.roundIndex,
                    })
                  : t("workflowRun.loopView.overview")}
            </h2>
            <span className="rounded-[var(--wf-radius-chip)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-1.5 py-0.5 text-[11px] leading-tight font-medium text-muted-foreground">
              {kindLabel}
            </span>
            <RunStatusBadge status={displayStatus} quiet />
          </div>
          <p className="mt-1.5 text-[13px] leading-5 text-muted-foreground">
            {showResult
              ? t(reason)
              : round === undefined
                ? t("workflowRun.loopView.empty")
                : t(loopRoundOutcome(run, round))}
          </p>
        </div>
        <RunInspectorToggle open={inspectorOpen} onToggle={onToggleInspector} />
      </div>

      {hasBody && (
        <div className="border-t border-border/60 px-5 pt-3.5 pb-5">
          {showResult ? (
            <div className="space-y-3">
              {parent?.errorMessage && (
                <RunSelectableText className="rounded-[var(--wf-radius-card)] border border-destructive/30 bg-destructive/5 px-4 py-3 text-sm text-destructive">
                  {parent.errorMessage}
                </RunSelectableText>
              )}
              {parent?.status === "succeeded" &&
                parent.output?.summary !== undefined && (
                  <RunTextBlock
                    label={t("workflowRun.inspector.output")}
                    showLabel={false}
                    text={formatWorkflowNodeOutput(parent.output.summary)}
                    className="max-h-96 rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/70 p-3.5 font-mono text-xs leading-5"
                  />
                )}
            </div>
          ) : round === undefined ? null : (
            <div className="space-y-2.5">
              {members.map((id) => {
                const node = run.definitionSnapshot.nodes.find(
                  (node) => node.id === id,
                )!;
                const state = round.nodeStates[id];
                const memberMeta = getNodeMetadata(node.data.kind);
                const MemberIcon = memberMeta.icon;
                return (
                  <article
                    key={id}
                    className="overflow-hidden rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/55 transition-colors hover:border-[color:var(--wf-border-hover)]"
                  >
                    <button
                      type="button"
                      className="flex w-full cursor-pointer items-center justify-between gap-3 px-3.5 py-2.5 text-left text-[13px] font-medium transition-colors hover:bg-[var(--wf-surface-inset)]"
                      onClick={() => onFocusNode(id)}
                    >
                      <span className="flex min-w-0 items-center gap-2.5">
                        <span
                          className={cn(
                            "flex size-6 shrink-0 items-center justify-center rounded-[6px]",
                            memberMeta.tone,
                          )}
                        >
                          <MemberIcon className="size-3.5" stroke={1.85} />
                        </span>
                        <span className="truncate">{node.data.title}</span>
                      </span>
                      <span className="flex shrink-0 items-center gap-2">
                        {state ? (
                          <RunStatusBadge status={state.status} quiet />
                        ) : (
                          <span className="text-xs font-normal text-muted-foreground">
                            {t("workflowRun.theater.notRunThisRound")}
                          </span>
                        )}
                        <IconChevronRight
                          className="size-3.5 text-muted-foreground/65"
                          aria-hidden="true"
                        />
                      </span>
                    </button>
                    {state?.status === "succeeded" &&
                      state.output?.summary !== undefined && (
                        <div className="border-t border-border/50 px-3.5 py-2.5">
                          <RunTextBlock
                            label={`${node.data.title} · ${t("workflowRun.inspector.output")}`}
                            showLabel={false}
                            text={formatWorkflowNodeOutput(
                              state.output.summary,
                            )}
                            className="max-h-48 rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] p-2.5 font-mono text-xs leading-5"
                          />
                        </div>
                      )}
                    {state?.errorMessage && (
                      <div className="border-t border-border/50 px-3.5 py-2.5">
                        <RunSelectableText className="rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/5 px-3 py-2 text-xs text-destructive">
                          {state.errorMessage}
                        </RunSelectableText>
                      </div>
                    )}
                    {node.data.kind === "agent" &&
                      state?.status === "running" && (
                        <p className="border-t border-border/50 px-3.5 py-2 text-xs text-muted-foreground">
                          {t("workflowRun.loopView.outputPending")}
                        </p>
                      )}
                  </article>
                );
              })}
            </div>
          )}
        </div>
      )}
    </section>
  );
}

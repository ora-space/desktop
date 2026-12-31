import { useTranslation } from "react-i18next";
import { cn } from "@ora/ui";
import type {
  GraphWorkflowRound,
  GraphWorkflowRun,
} from "@ora/workflow-runtime";
import { RunStatusMark } from "./run-status-mark";
import { runStatusTone } from "./run-status-style";

/** Keeps branch alternatives out of the active round path without hiding their inspection entry. */
export function RunLoopMemberPath({
  run,
  round,
  memberIds,
  primaryId,
  onFocusNode,
}: {
  run: GraphWorkflowRun;
  round: GraphWorkflowRound;
  memberIds: string[];
  primaryId: string | null;
  onFocusNode: (id: string) => void;
}) {
  const { t } = useTranslation();
  const nodes = memberIds.flatMap((id) => {
    const node = run.definitionSnapshot.nodes.find((node) => node.id === id);
    return node ? [node] : [];
  });
  const recorded = nodes.filter((node) => {
    const state = round.nodeStates[node.id];
    return (
      state !== undefined &&
      state.status !== "inactive" &&
      state.status !== "idle"
    );
  });
  const remaining = nodes.filter((node) => !recorded.includes(node));
  const renderNode = (node: (typeof nodes)[number]) => {
    const state = round.nodeStates[node.id];
    const status = state?.status ?? "inactive";
    const label = recorded.includes(node)
      ? t(runStatusTone(status).labelKey)
      : t("workflowRun.theater.notRunThisRound");
    return (
      <button
        key={node.id}
        type="button"
        data-path-node={node.id}
        aria-current={primaryId === node.id ? "step" : undefined}
        aria-label={`${node.data.title}: ${label}`}
        onClick={() => onFocusNode(node.id)}
        className={cn(
          "flex min-w-0 cursor-pointer items-center gap-2 rounded-[var(--wf-radius-control)] border px-3 py-2 text-left text-xs font-medium transition-colors",
          primaryId === node.id
            ? "border-sky-500/50 bg-sky-500/12 text-foreground shadow-2xs"
            : "border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] hover:border-[color:var(--wf-border-hover)] hover:bg-[var(--wf-surface-inset)]",
        )}
      >
        <RunStatusMark status={status} quiet />
        <span className="min-w-0 break-words">{node.data.title}</span>
      </button>
    );
  };
  return (
    <div className="space-y-2 border-t border-border/60 pt-2.5">
      <p className="text-[11.5px] font-medium text-muted-foreground">
        {t("workflowRun.loopView.recordedNodes")}
      </p>
      <div
        className="grid grid-cols-2 gap-2 sm:grid-cols-3"
        aria-label={t("workflowRun.loopView.recordedNodes")}
      >
        {recorded.map(renderNode)}
      </div>
      {remaining.length > 0 && (
        <details
          key={round.id}
          className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)]/60 px-2.5 py-1.5 text-xs text-muted-foreground"
        >
          <summary className="cursor-pointer py-0.5 text-[11.5px] font-medium hover:text-foreground">
            {t("workflowRun.loopView.unexecutedNodes", {
              count: remaining.length,
            })}
          </summary>
          <div className="grid grid-cols-2 gap-2 pt-2 sm:grid-cols-3">
            {remaining.map(renderNode)}
          </div>
        </details>
      )}
    </div>
  );
}

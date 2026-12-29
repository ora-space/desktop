import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { Button, cn } from "@ora/ui";
import { IconBan, IconCheck, IconMap, IconX } from "@tabler/icons-react";
import { formatElapsedDuration } from "../../lib/format";
import { RunStatusBadge } from "./run-status-mark";
import { runStatusTone } from "./run-status-style";
import { formatWorkflowNodeOutput } from "./format-node-output";
import { projectRunPathStructure } from "./run-path-structure";
import { RunTextBlock } from "./run-text";
import type {
  GraphWorkflowRun,
  GraphWorkflowRunStatus,
} from "@ora/workflow-runtime";

interface RunResultActProps {
  run: GraphWorkflowRun;
  artifactCount: number;
  /** Total files the run-task worktree changed across the whole run. */
  changedFileCount?: number;
  onShowOverview: () => void;
  onOpenArtifacts?: () => void;
}

/**
 * End-of-run Theater surface when focus is not pinned to a history act.
 * Path chips still open single-node review; Run again stays in the header.
 */
export function RunResultAct({
  run,
  artifactCount,
  changedFileCount = 0,
  onShowOverview,
  onOpenArtifacts,
}: RunResultActProps) {
  const { t } = useTranslation();
  const tone = runStatusTone(run.status);
  const titleKey = `workflowRun.result.title.${run.status}` as const;
  const bodyKey = `workflowRun.result.body.${run.status}` as const;

  const progress = useMemo(() => {
    const stages = projectRunPathStructure(run.definitionSnapshot).filter(
      (stage) => run.nodeStates[stage.nodeId]?.status !== "inactive",
    );
    const total = stages.length;
    const done = stages.filter((stage) => {
      const status = run.nodeStates[stage.nodeId]?.status;
      return (
        status === "succeeded" ||
        status === "failed" ||
        status === "cancelled" ||
        status === "failed_handled"
      );
    }).length;
    return { done, total };
  }, [run.definitionSnapshot, run.nodeStates]);

  const elapsedLabel = useMemo(() => {
    const endMs =
      run.finishedAt !== undefined ? Date.parse(run.finishedAt) : Number.NaN;
    if (!Number.isFinite(endMs)) return null;
    const nodeStarts = Object.values(run.nodeStates)
      .map((state) =>
        state.startedAt !== undefined
          ? Date.parse(state.startedAt)
          : Number.NaN,
      )
      .filter((ms) => Number.isFinite(ms));
    const startMs =
      nodeStarts.length > 0
        ? Math.min(...nodeStarts)
        : Date.parse(run.createdAt);
    if (!Number.isFinite(startMs) || endMs < startMs) return null;
    return formatElapsedDuration(endMs - startMs);
  }, [run.createdAt, run.finishedAt, run.nodeStates]);

  return (
    <div
      className={cn(
        "mx-auto w-full max-w-2xl",
        "animate-in fade-in zoom-in-95 slide-in-from-bottom-2",
        "duration-300 ease-[var(--wf-ease-out)] fill-mode-both",
        "motion-reduce:animate-none",
      )}
    >
      <section
        className={cn(
          "rounded-[var(--wf-radius-container)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] p-5 shadow-[var(--wf-shadow-card)]",
          tone.ring,
          "ring-1",
        )}
        aria-live="polite"
      >
        <div className="flex items-start gap-3.5">
          <ResultHeroMark status={run.status} />
          <div className="min-w-0 flex-1 space-y-1.5">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-base font-semibold tracking-tight text-foreground">
                {t(titleKey)}
              </h2>
              <RunStatusBadge status={run.status} quiet />
            </div>
            <p className="text-[13px] leading-5 text-muted-foreground">
              {t(bodyKey)}
            </p>
            <p className="truncate text-xs text-muted-foreground/80">
              {run.name}
            </p>
          </div>
        </div>

        <dl className="mt-4 grid grid-cols-2 gap-2.5 sm:grid-cols-[repeat(auto-fit,minmax(130px,1fr))]">
          {progress.total > 0 && (
            <div className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/70 px-3 py-2">
              <dt className="text-[11px] text-muted-foreground">
                {t("workflowRun.field.progress")}
              </dt>
              <dd className="mt-0.5 text-sm font-semibold tabular-nums text-foreground">
                {t("workflowRun.progressValue", progress)}
              </dd>
            </div>
          )}
          {elapsedLabel !== null && (
            <div className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/70 px-3 py-2">
              <dt className="text-[11px] text-muted-foreground">
                {t("workflowRun.theater.duration")}
              </dt>
              <dd className="mt-0.5 text-sm font-semibold tabular-nums text-foreground">
                {elapsedLabel}
              </dd>
            </div>
          )}
          <div className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/70 px-3 py-2">
            <dt className="text-[11px] text-muted-foreground">
              {t("workflowRun.field.fileChanges")}
            </dt>
            <dd className="mt-0.5 text-sm font-semibold tabular-nums text-foreground">
              {changedFileCount}
            </dd>
          </div>
          {artifactCount > 0 && (
            <div className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/70 px-3 py-2">
              <dt className="text-[11px] text-muted-foreground">
                {t("workflowRun.artifacts.title")}
              </dt>
              <dd className="mt-0.5 text-sm font-semibold tabular-nums text-foreground">
                {artifactCount}
              </dd>
            </div>
          )}
        </dl>

        {run.status === "succeeded" && run.finalOutput !== undefined && (
          <div className="mt-4 rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/70 px-4 py-3">
            <RunTextBlock
              label={t("workflowRun.inspector.output")}
              labelClassName="text-[11.5px] font-medium text-muted-foreground"
              text={formatWorkflowNodeOutput(run.finalOutput)}
              className="mt-1 max-h-96 font-mono text-xs leading-5 text-foreground/90"
            />
          </div>
        )}

        <div className="mt-4 flex flex-wrap items-center justify-between gap-2 border-t border-border/60 pt-3.5">
          <div className="flex flex-wrap items-center gap-2">
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="h-8 cursor-pointer gap-1.5 text-xs"
              onClick={onShowOverview}
            >
              <IconMap className="size-3.5" />
              {t("workflowRun.result.showOverview")}
            </Button>
            {artifactCount > 0 && onOpenArtifacts !== undefined && (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-8 cursor-pointer text-xs"
                onClick={onOpenArtifacts}
              >
                {t("workflowRun.result.openArtifacts")}
              </Button>
            )}
          </div>
          <p className="text-[11px] leading-4 text-muted-foreground">
            {t("workflowRun.result.pathHint")}
          </p>
        </div>
      </section>
    </div>
  );
}

/** Single hero status tile — avoids nesting RunStatusMark's own glyph. */
function ResultHeroMark({ status }: { status: GraphWorkflowRunStatus }) {
  const glyphClass = "size-5";
  return (
    <span
      className={cn(
        "mt-0.5 flex size-10 shrink-0 items-center justify-center rounded-[10px] text-white shadow-xs",
        status === "succeeded" && "bg-emerald-500",
        status === "failed" && "bg-rose-500",
        status === "cancelled" && "bg-zinc-400 dark:bg-zinc-500",
        (status === "pending" ||
          status === "running" ||
          status === "awaiting_input") &&
          "bg-muted text-muted-foreground",
      )}
      aria-hidden
    >
      {status === "succeeded" && (
        <IconCheck className={glyphClass} stroke={2.5} />
      )}
      {status === "failed" && <IconX className={glyphClass} stroke={2.5} />}
      {status === "cancelled" && (
        <IconBan className={glyphClass} stroke={2.5} />
      )}
    </span>
  );
}

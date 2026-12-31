import { useTranslation } from "react-i18next";
import { useMemo, type RefObject } from "react";
import { IconChevronRight } from "@tabler/icons-react";
import { cn } from "@ora/ui";
import { RunRetryWaitLabel } from "./run-retry-wait-label";
import { retryWaitAttemptText } from "./retry-countdown";
import { RunStatusMark } from "./run-status-mark";
import { runStatusTone } from "./run-status-style";
import {
  type GraphWorkflowRun,
  type GraphWorkflowRound,
  type HitlRequest,
} from "@ora/workflow-runtime";
import {
  projectRunPathStructure,
  type RunPathRegionStage,
} from "./run-path-structure";
import { RunTheaterRegionNavigator } from "./run-theater-region-navigator";
import {
  iterationItemIndices,
  iterationTotalRounds,
} from "./run-debug-position";
import "./theater-motion.css";

interface RunTheaterPathRailProps {
  run: GraphWorkflowRun;
  primaryId: string | null;
  activeIds: readonly string[];
  openHitls: readonly HitlRequest[];
  artifactCountByNode: Readonly<Record<string, number>>;
  selectedRound?: number | null;
  onRoundChange?: (round: number) => void;
  /** When true, no path chip is marked current (result act has the stage). */
  showResultAct: boolean;
  pathRailRef: RefObject<HTMLDivElement | null>;
  onFocusNode: (nodeId: string) => void;
  onExpandHitl: (requestId: string) => void;
  /** Terminal path review → back to the result act. */
  onShowResultAct?: () => void;
  loopRound?: GraphWorkflowRound;
  onLoopRoundChange?: (roundId: string) => void;
  onLoopOverview?: () => void;
  onLoopResult?: () => void;
  loopResultSelected?: boolean;
  /** Reserves right clearance on Row 1 when WorkspaceReviewLayout floats Changes/Files over top-right. */
  reserveReviewControls?: boolean;
}

/**
 * Theater header: outer progress path plus the selected iteration's nested phases.
 * Waiting chips expand HITL; all other chips change the focused act.
 */
export function RunTheaterPathRail({
  run,
  primaryId,
  activeIds,
  openHitls,
  artifactCountByNode,
  selectedRound = null,
  onRoundChange,
  showResultAct,
  pathRailRef,
  onFocusNode,
  onExpandHitl,
  onShowResultAct,
  loopRound,
  onLoopRoundChange,
  onLoopOverview,
  onLoopResult,
  loopResultSelected,
  reserveReviewControls = false,
}: RunTheaterPathRailProps) {
  const { t } = useTranslation();
  const nodeById = useMemo(
    () => new Map(run.definitionSnapshot.nodes.map((node) => [node.id, node])),
    [run.definitionSnapshot.nodes],
  );
  const pathStages = useMemo(
    () =>
      projectRunPathStructure(run.definitionSnapshot).filter(
        (stage) => run.nodeStates[stage.nodeId]?.status !== "inactive",
      ),
    [run.definitionSnapshot, run.nodeStates],
  );
  const activeRegion = useMemo(
    () =>
      pathStages.find(
        (stage): stage is RunPathRegionStage =>
          stage.type === "region" &&
          (stage.nodeId === primaryId ||
            stage.phases.some((phase) =>
              phase.nodeIds.includes(primaryId ?? ""),
            )),
      ) ?? null,
    [pathStages, primaryId],
  );
  const progress = useMemo(() => {
    const total = Math.max(pathStages.length, 1);
    const done = pathStages.filter((stage) => {
      const status = run.nodeStates[stage.nodeId]?.status;
      return (
        status === "succeeded" ||
        status === "failed" ||
        status === "cancelled" ||
        status === "failed_handled"
      );
    }).length;
    return { done, total, percent: Math.round((done / total) * 100) };
  }, [pathStages, run.nodeStates]);
  const activeIdSet = useMemo(() => new Set(activeIds), [activeIds]);
  const hitlByNodeId = useMemo(
    () => new Map(openHitls.map((request) => [request.nodeId, request])),
    [openHitls],
  );
  const terminal = onShowResultAct !== undefined;

  return (
    <div
      ref={pathRailRef}
      className="@container shrink-0 border-b border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] px-4 pt-2.5 pb-2"
    >
      <div className="mx-auto flex w-full max-w-4xl flex-col gap-2">
        <div
          className={cn(
            "flex min-h-6 items-center gap-3",
            reserveReviewControls && "pr-44 @[1280px]:pr-0",
          )}
        >
          <p className="shrink-0 text-[11px] font-medium text-muted-foreground">
            {t("workflowRun.theater.path")}
          </p>
          <div
            className="h-1.5 flex-1 overflow-hidden rounded-full bg-muted"
            role="progressbar"
            aria-valuenow={progress.percent}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-label={t("workflowRun.field.progress")}
          >
            <div
              className={cn(
                "relative h-full overflow-hidden rounded-full bg-foreground/75 transition-[width] duration-500 ease-[var(--wf-ease-out)] motion-reduce:transition-none",
                run.status === "running" && "bg-sky-600/80",
                run.status === "awaiting_input" && "bg-amber-600/80",
                run.status === "succeeded" && "bg-emerald-600/75",
                run.status === "failed" && "bg-rose-600/75",
                run.status === "cancelled" && "bg-zinc-500/60",
              )}
              style={{ width: `${progress.percent}%` }}
            >
              {(run.status === "running" ||
                run.status === "awaiting_input") && (
                <span
                  className="theater-progress-sheen absolute inset-y-0 left-0"
                  aria-hidden
                />
              )}
            </div>
          </div>
          <p className="shrink-0 text-[11px] font-medium tabular-nums text-muted-foreground">
            {t("workflowRun.progressValue", {
              done: progress.done,
              total: progress.total,
            })}
          </p>
        </div>
        <div
          className="theater-scroll-fade theater-scroll-x -mx-2.5 overflow-x-auto px-2.5"
          data-slot="theater-path-rail"
        >
          <ol
            className="flex w-max items-center gap-1.5 pb-0.5"
            aria-label={t("workflowRun.theater.topLevelPath")}
            data-slot="theater-top-level-path"
          >
            {pathStages.map((stage, stageIndex) => {
              const node = nodeById.get(stage.nodeId);
              if (node === undefined) return null;
              const state = run.nodeStates[stage.nodeId] ?? {
                status: "idle" as const,
              };
              const tone = runStatusTone(state.status);
              const containsPrimary =
                stage.type === "region" &&
                stage.phases.some((phase) =>
                  phase.nodeIds.includes(primaryId ?? ""),
                );
              const selected =
                !showResultAct &&
                (stage.nodeId === primaryId || containsPrimary);
              const waiting =
                state.status === "awaiting_input" ||
                state.status === "task_blocked";
              const retryWait =
                state.status === "retry_waiting" ? state.retryWait : undefined;
              const active = activeIdSet.has(stage.nodeId);
              const nodeArtifactCount = artifactCountByNode[stage.nodeId] ?? 0;
              const roundCount =
                stage.type === "region" ? countRegionRounds(run, stage) : 0;
              return (
                <li key={stage.nodeId} className="flex items-center gap-1.5">
                  {stageIndex > 0 && (
                    <IconChevronRight
                      className="size-3 shrink-0 text-muted-foreground/45"
                      aria-hidden="true"
                    />
                  )}
                  <button
                    type="button"
                    data-path-node={stage.nodeId}
                    data-contains-current={containsPrimary ? "" : undefined}
                    data-waiting={waiting ? "" : undefined}
                    data-retry-waiting={
                      state.status === "retry_waiting" ? "" : undefined
                    }
                    onClick={() => {
                      const gate = hitlByNodeId.get(stage.nodeId);
                      if (gate !== undefined) {
                        onExpandHitl(gate.id);
                        return;
                      }
                      onFocusNode(stage.nodeId);
                    }}
                    className={cn(
                      "inline-flex cursor-pointer items-center gap-2 border px-2.5 py-1.5 text-left transition-[transform,color,background-color,border-color,box-shadow] duration-150",
                      stage.type === "region"
                        ? "max-w-[20rem] rounded-[var(--wf-radius-control)]"
                        : "max-w-[12.5rem] rounded-full",
                      selected && waiting
                        ? "theater-chip-pop border-amber-500/55 bg-amber-500/15 text-amber-950 shadow-xs dark:text-amber-50"
                        : selected && state.status === "retry_waiting"
                          ? "theater-chip-pop border-orange-500/55 bg-[var(--wf-surface-card)] shadow-xs"
                          : selected
                            ? "theater-chip-pop border-foreground/35 bg-[var(--wf-surface-card)] shadow-xs"
                            : waiting
                              ? "border-amber-500/40 bg-amber-500/10 text-amber-950 dark:text-amber-100"
                              : state.status === "retry_waiting"
                                ? "border-orange-500/40 bg-orange-500/10 text-orange-950 dark:text-orange-100"
                                : active
                                  ? "border-sky-500/40 bg-sky-500/10"
                                  : "border-transparent bg-[var(--wf-surface-inset)]/75 hover:border-border hover:bg-[var(--wf-surface-card)]",
                    )}
                    aria-current={selected ? "step" : undefined}
                    aria-label={`${node.data.title}: ${
                      retryWait !== undefined
                        ? retryWaitAttemptText(t, retryWait)
                        : t(tone.labelKey)
                    }`}
                  >
                    <RunStatusMark status={state.status} quiet />
                    <span className="truncate font-sans text-xs font-medium leading-snug">
                      {node.data.title}
                    </span>
                    {retryWait !== undefined && (
                      <RunRetryWaitLabel
                        wait={retryWait}
                        variant="compact"
                        className="shrink-0 text-[10px] tabular-nums text-orange-800 dark:text-orange-200"
                      />
                    )}
                    {stage.type === "region" && (
                      <span className="shrink-0 text-[11px] font-medium tabular-nums text-muted-foreground">
                        {roundCount > 0
                          ? t("workflowRun.theater.iterationChipSummary", {
                              members: stage.memberCount,
                              rounds: roundCount,
                            })
                          : t("workflowRun.theater.iterationMembers", {
                              members: stage.memberCount,
                            })}
                      </span>
                    )}
                    {nodeArtifactCount > 0 && (
                      <span
                        className="shrink-0 rounded-full bg-muted px-1.5 text-[10.5px] font-medium tabular-nums text-muted-foreground"
                        aria-label={t("workflowRun.artifacts.countBadge", {
                          count: nodeArtifactCount,
                        })}
                      >
                        {nodeArtifactCount}
                      </span>
                    )}
                  </button>
                </li>
              );
            })}
            {terminal && (
              <li className="flex items-center gap-1.5">
                {pathStages.length > 0 && (
                  <IconChevronRight
                    className="size-3 shrink-0 text-muted-foreground/45"
                    aria-hidden="true"
                  />
                )}
                <button
                  type="button"
                  data-path-result=""
                  onClick={onShowResultAct}
                  className={cn(
                    "inline-flex max-w-[12rem] cursor-pointer items-center gap-2 rounded-full border px-2.5 py-1.5 text-left transition-[transform,color,background-color,border-color,box-shadow] duration-150",
                    showResultAct
                      ? cn(
                          "theater-chip-pop bg-[var(--wf-surface-card)] shadow-xs",
                          run.status === "succeeded" && "border-emerald-500/45",
                          run.status === "failed" && "border-rose-500/45",
                          run.status === "cancelled" && "border-zinc-400/45",
                        )
                      : cn(
                          "bg-[var(--wf-surface-inset)]/75 hover:bg-[var(--wf-surface-card)]",
                          run.status === "succeeded" &&
                            "border-emerald-500/25 hover:border-emerald-500/40",
                          run.status === "failed" &&
                            "border-rose-500/25 hover:border-rose-500/40",
                          run.status === "cancelled" &&
                            "border-zinc-400/25 hover:border-zinc-400/40",
                        ),
                  )}
                  aria-current={showResultAct ? "step" : undefined}
                  aria-label={`${t("workflowRun.result.pathChip")}: ${t(runStatusTone(run.status).labelKey)}`}
                >
                  <RunStatusMark status={run.status} quiet />
                  <span className="truncate font-sans text-xs font-medium leading-snug">
                    {t("workflowRun.result.pathChip")}
                  </span>
                </button>
              </li>
            )}
          </ol>
        </div>
        {activeRegion !== null && (
          <RunTheaterRegionNavigator
            run={run}
            region={activeRegion}
            primaryId={primaryId}
            selectedRound={selectedRound}
            artifactCountByNode={artifactCountByNode}
            onRoundChange={onRoundChange}
            onFocusNode={onFocusNode}
            loopRound={loopRound}
            onLoopRoundChange={onLoopRoundChange}
            onLoopOverview={onLoopOverview}
            onLoopResult={onLoopResult}
            loopResultSelected={loopResultSelected}
          />
        )}
      </div>
    </div>
  );
}

/** Counts distinct persisted rounds represented by an iteration's members. */
function countRegionRounds(
  run: GraphWorkflowRun,
  region: RunPathRegionStage,
): number {
  if (
    run.definitionSnapshot.nodes.find((node) => node.id === region.nodeId)?.data
      .kind === "loop"
  ) {
    return (run.rounds ?? []).filter(
      (round) => round.parentLoopNodeId === region.nodeId,
    ).length;
  }
  const started = iterationItemIndices(
    run,
    region.nodeId,
    region.phases.flatMap((phase) => phase.nodeIds),
  ).length;
  return iterationTotalRounds(run, region.nodeId, started);
}

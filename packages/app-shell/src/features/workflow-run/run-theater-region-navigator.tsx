import { useState } from "react";
import {
  iterationItemIndices,
  iterationTotalRounds,
} from "./run-debug-position";
import { IconChevronLeft, IconChevronRight } from "@tabler/icons-react";
import { useTranslation } from "react-i18next";
import { cn, Popover, PopoverContent, PopoverTrigger } from "@ora/ui";
import type {
  GraphWorkflowNodeState,
  GraphWorkflowRound,
  GraphWorkflowRun,
} from "@ora/workflow-runtime";
import { RunRetryWaitLabel } from "./run-retry-wait-label";
import { retryWaitAttemptText } from "./retry-countdown";
import { RunStatusMark } from "./run-status-mark";
import { runStatusTone } from "./run-status-style";
import type { RunPathRegionStage } from "./run-path-structure";
import { formatElapsedDuration } from "../../lib/format";
import { loopRoundLabel, loopRoundOutcome } from "./loop-round-state";
import { RunLoopMemberPath } from "./run-loop-member-path";

interface RunTheaterRegionNavigatorProps {
  run: GraphWorkflowRun;
  region: RunPathRegionStage;
  primaryId: string | null;
  selectedRound: number | null;
  artifactCountByNode: Readonly<Record<string, number>>;
  onRoundChange?: (round: number) => void;
  onFocusNode: (nodeId: string) => void;
  loopRound?: GraphWorkflowRound;
  onLoopRoundChange?: (roundId: string) => void;
  onLoopOverview?: () => void;
  onLoopResult?: () => void;
  loopResultSelected?: boolean;
}

/** Persistent iteration hierarchy shown below the outer Theater path. */
export function RunTheaterRegionNavigator({
  run,
  region,
  primaryId,
  selectedRound,
  artifactCountByNode,
  onRoundChange,
  onFocusNode,
  loopRound,
  onLoopRoundChange,
  onLoopOverview,
  onLoopResult,
  loopResultSelected,
}: RunTheaterRegionNavigatorProps) {
  const { t } = useTranslation();
  const [roundMenuOpen, setRoundMenuOpen] = useState(false);
  const nodeById = new Map(
    run.definitionSnapshot.nodes.map((node) => [node.id, node]),
  );
  const regionNode = nodeById.get(region.nodeId);
  const isLoop = regionNode?.data.kind === "loop";
  const loopRounds = (run.rounds ?? [])
    .filter((round) => round.parentLoopNodeId === region.nodeId)
    .sort((a, b) => a.roundIndex - b.roundIndex);
  const memberIds = region.phases.flatMap((phase) => phase.nodeIds);
  const hasMultipleAttempts =
    new Set(loopRounds.map((round) => round.parentLoopNodeRunId)).size > 1;
  const rounds = iterationItemIndices(run, region.nodeId, memberIds);
  const totalRounds = iterationTotalRounds(run, region.nodeId, rounds.length);
  const effectiveRound =
    selectedRound !== null && rounds.includes(selectedRound)
      ? selectedRound
      : (rounds[rounds.length - 1] ?? null);
  const roundPosition =
    effectiveRound === null ? -1 : rounds.indexOf(effectiveRound);
  const regionTitle = regionNode?.data.title ?? region.nodeId;
  const regionLabel =
    effectiveRound === null
      ? regionTitle
      : t("workflowRun.theater.iterationNavigatorLabel", {
          name: regionTitle,
          round: effectiveRound + 1,
          total: totalRounds,
        });
  const waitingMembers = memberIds
    .map((nodeId) => {
      const state = isLoop
        ? loopRound?.nodeStates[nodeId]
        : effectiveRound !== null
          ? stateForRound(run, nodeId, effectiveRound)
          : undefined;
      if (
        state?.status !== "awaiting_input" &&
        state?.status !== "task_blocked"
      ) {
        return null;
      }
      return {
        nodeId,
        title: nodeById.get(nodeId)?.data.title ?? nodeId,
        status: state.status,
        nodeRunId: state.nodeRunId,
      };
    })
    .filter((entry): entry is NonNullable<typeof entry> => entry !== null);
  const blockedMember = waitingMembers.some(
    (entry) => entry.status === "task_blocked",
  );
  const awaitingMember = waitingMembers.some(
    (entry) => entry.status === "awaiting_input",
  );
  const completedMembers =
    effectiveRound === null
      ? 0
      : memberIds.filter((nodeId) => {
          const status = stateForRound(run, nodeId, effectiveRound)?.status;
          return (
            status === "succeeded" ||
            status === "failed" ||
            status === "failed_handled" ||
            status === "cancelled"
          );
        }).length;

  return (
    <section
      className={cn(
        "rounded-[var(--wf-radius-card)] border px-3 py-2.5",
        isLoop
          ? "border-sky-500/22 bg-sky-500/[0.04]"
          : "border-violet-500/22 bg-violet-500/[0.04]",
      )}
      role="region"
      aria-label={regionLabel}
      data-iteration-region={isLoop ? undefined : region.nodeId}
      data-loop-region={isLoop ? region.nodeId : undefined}
    >
      <div className="mb-2.5 flex items-center justify-between gap-3">
        <div className="min-w-0">
          <p className="truncate text-[13px] font-semibold leading-snug text-foreground">
            {regionTitle}
          </p>
          <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs leading-snug text-muted-foreground">
            <span>
              {isLoop
                ? t("workflowRun.loopView.progress", {
                    count: loopRounds.length,
                    max: regionNode?.data.loopConfig?.maxIterations ?? "—",
                  })
                : totalRounds > 0
                  ? t("workflowRun.theater.iterationSummary", {
                      members: region.memberCount,
                      rounds: totalRounds,
                    })
                  : t("workflowRun.theater.iterationMembers", {
                      members: region.memberCount,
                    })}
            </span>
            {!isLoop && blockedMember && (
              <span>{t("workflowRun.status.task_blocked")}</span>
            )}
            {!isLoop && !blockedMember && awaitingMember && (
              <span>{t("workflowRun.status.awaiting_input")}</span>
            )}
            {!isLoop && effectiveRound !== null && (
              <span>
                {t("workflowRun.theater.iterationRoundProgress", {
                  done: completedMembers,
                  total: memberIds.length,
                })}
              </span>
            )}
          </div>
          {waitingMembers.length > 0 && (
            <div
              className="mt-1.5 flex flex-wrap items-center gap-1.5"
              data-scoped-waiting-entries=""
            >
              {waitingMembers.map((entry) => (
                <button
                  key={entry.nodeRunId ?? entry.nodeId}
                  type="button"
                  data-waiting-member={entry.nodeId}
                  data-waiting-node-run-id={entry.nodeRunId}
                  onClick={() => onFocusNode(entry.nodeId)}
                  className={cn(
                    "inline-flex cursor-pointer items-center gap-1.5 rounded-md border px-2 py-0.5 text-[11px] font-medium transition-colors",
                    primaryId === entry.nodeId
                      ? "border-amber-500/60 bg-amber-500/20 text-amber-950 dark:text-amber-50"
                      : "border-amber-500/35 bg-amber-500/10 text-amber-900 hover:bg-amber-500/15 dark:text-amber-100",
                  )}
                >
                  <RunStatusMark status={entry.status} quiet />
                  <span>{entry.title}</span>
                  {entry.nodeRunId !== undefined && (
                    <span className="font-mono text-[10px] opacity-75">
                      {entry.nodeRunId}
                    </span>
                  )}
                </button>
              ))}
            </div>
          )}
        </div>
        {isLoop && (
          <button
            type="button"
            className={cn(
              "shrink-0 cursor-pointer rounded-[var(--wf-radius-control)] border px-2.5 py-1 text-xs font-medium transition-colors",
              loopResultSelected
                ? "border-sky-500/50 bg-sky-500/15 text-sky-900 shadow-2xs dark:text-sky-100"
                : "border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] text-muted-foreground hover:border-[color:var(--wf-border-hover)] hover:text-foreground",
            )}
            aria-pressed={loopResultSelected}
            onClick={onLoopResult}
          >
            {t("workflowRun.loopView.result")}
          </button>
        )}
        {!isLoop && effectiveRound !== null && totalRounds > 1 && (
          <div
            className="flex shrink-0 items-center gap-0.5"
            role="group"
            aria-label={t("workflowRun.inspector.rounds")}
          >
            <button
              type="button"
              className="flex size-7 cursor-pointer items-center justify-center rounded-md text-muted-foreground hover:bg-background hover:text-foreground disabled:cursor-default disabled:opacity-35"
              aria-label={t("workflowRun.theater.previousRound")}
              disabled={roundPosition <= 0}
              onClick={() => {
                const previous = rounds[roundPosition - 1];
                if (previous !== undefined) onRoundChange?.(previous);
              }}
            >
              <IconChevronLeft className="size-4" />
            </button>
            <Popover open={roundMenuOpen} onOpenChange={setRoundMenuOpen}>
              <PopoverTrigger
                render={
                  <button
                    type="button"
                    className="min-w-[4.5rem] cursor-pointer rounded-md px-2 py-1 text-center text-xs font-semibold tabular-nums text-violet-700 hover:bg-background dark:text-violet-300"
                    aria-label={t("workflowRun.theater.selectRound")}
                  />
                }
              >
                {t("workflowRun.theater.roundPosition", {
                  round: effectiveRound + 1,
                  total: totalRounds,
                })}
              </PopoverTrigger>
              <PopoverContent align="end" className="w-40 p-1.5">
                <div
                  className="flex max-h-56 flex-col gap-0.5 overflow-y-auto [scrollbar-color:color-mix(in_oklab,var(--muted-foreground)_45%,transparent)_transparent] [scrollbar-width:thin] dark:scheme-dark"
                  role="listbox"
                  aria-label={t("workflowRun.inspector.rounds")}
                >
                  {rounds.map((round) => (
                    <button
                      key={round}
                      type="button"
                      role="option"
                      aria-selected={round === effectiveRound}
                      className={cn(
                        "cursor-pointer rounded-md px-2.5 py-1.5 text-left text-xs tabular-nums hover:bg-muted",
                        round === effectiveRound &&
                          "bg-violet-500/10 font-medium text-violet-700 dark:text-violet-300",
                      )}
                      onClick={() => {
                        onRoundChange?.(round);
                        setRoundMenuOpen(false);
                      }}
                    >
                      {t("workflowRun.theater.roundOption", {
                        round: round + 1,
                      })}
                    </button>
                  ))}
                </div>
              </PopoverContent>
            </Popover>
            <button
              type="button"
              className="flex size-7 cursor-pointer items-center justify-center rounded-md text-muted-foreground hover:bg-background hover:text-foreground disabled:cursor-default disabled:opacity-35"
              aria-label={t("workflowRun.theater.nextRound")}
              disabled={roundPosition >= rounds.length - 1}
              onClick={() => {
                const next = rounds[roundPosition + 1];
                if (next !== undefined) onRoundChange?.(next);
              }}
            >
              <IconChevronRight className="size-4" />
            </button>
          </div>
        )}
      </div>

      {isLoop && (
        <div
          className="mb-3 flex max-h-32 flex-wrap gap-1.5 overflow-y-auto [scrollbar-color:color-mix(in_oklab,var(--muted-foreground)_45%,transparent)_transparent] [scrollbar-width:thin] dark:scheme-dark"
          role="group"
          aria-label={t("workflowRun.inspector.rounds")}
        >
          {loopRounds.length === 0 && (
            <p className="text-xs text-muted-foreground">
              {t("workflowRun.loopView.empty")}
            </p>
          )}
          {loopRounds.map((round) => {
            const label = loopRoundLabel(
              t("workflowRun.loopRounds.round", { round: round.roundIndex }),
              round,
              hasMultipleAttempts,
            );
            return (
              <button
                key={round.id}
                type="button"
                aria-pressed={!loopResultSelected && loopRound?.id === round.id}
                aria-label={`${label} · ${t(loopRoundOutcome(run, round))}`}
                title={t(loopRoundOutcome(run, round))}
                onClick={() => onLoopRoundChange?.(round.id)}
                className={cn(
                  "inline-flex cursor-pointer items-center gap-1.5 rounded-[var(--wf-radius-control)] border px-2.5 py-1 text-xs font-medium transition-colors",
                  !loopResultSelected && loopRound?.id === round.id
                    ? "border-sky-500/50 bg-sky-500/15 text-sky-900 shadow-2xs dark:text-sky-100"
                    : "border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] text-muted-foreground hover:border-[color:var(--wf-border-hover)] hover:text-foreground",
                )}
              >
                <RunStatusMark status={round.status} quiet />
                {label}
              </button>
            );
          })}
        </div>
      )}
      {isLoop && loopRound !== undefined && !loopResultSelected && (
        <div className="mb-2 flex items-center justify-between gap-3">
          <span className="text-xs text-muted-foreground">
            {t(loopRoundOutcome(run, loopRound))}
          </span>
          <button
            type="button"
            className="shrink-0 cursor-pointer rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] px-2.5 py-1 text-xs font-medium text-muted-foreground transition-colors hover:border-[color:var(--wf-border-hover)] hover:text-foreground"
            onClick={onLoopOverview}
          >
            {t("workflowRun.loopView.overview")}
          </button>
        </div>
      )}
      {isLoop && loopRound !== undefined && !loopResultSelected && (
        <RunLoopMemberPath
          run={run}
          round={loopRound}
          memberIds={memberIds}
          primaryId={primaryId}
          onFocusNode={onFocusNode}
        />
      )}
      {!isLoop && (
        <div className="theater-scroll-x overflow-x-auto pb-0.5">
          <ol
            className="flex w-max items-stretch gap-2"
            aria-label={regionLabel}
          >
            {region.phases.map((phase, phaseIndex) => (
              <li key={phase.id} className="flex items-center gap-2">
                {phaseIndex > 0 && (
                  <IconChevronRight
                    className="size-3.5 shrink-0 text-muted-foreground/50"
                    aria-hidden="true"
                  />
                )}
                <div
                  className={cn(
                    "relative flex gap-1.5 rounded-lg border px-1.5 pb-1.5 pt-5",
                    phase.kind === "parallel"
                      ? "border-sky-500/25 bg-sky-500/[0.035]"
                      : phase.kind === "conditional"
                        ? "border-amber-500/25 bg-amber-500/[0.035]"
                        : "border-transparent p-0",
                  )}
                  role="group"
                  aria-label={phaseLabel(t, phase.kind, phase.nodeIds.length)}
                  data-region-phase-kind={phase.kind}
                >
                  {phase.kind !== "single" && (
                    <span className="absolute left-2 top-1 text-[10px] font-medium text-muted-foreground">
                      {phaseLabel(t, phase.kind, phase.nodeIds.length)}
                    </span>
                  )}
                  {phase.nodeIds.map((nodeId) => {
                    const node = nodeById.get(nodeId);
                    if (node === undefined) return null;
                    const state = isLoop
                      ? (loopRound?.nodeStates[nodeId] ?? null)
                      : stateForRound(run, nodeId, effectiveRound);
                    const notRun = state === null;
                    const tone = runStatusTone(
                      state?.status ?? ("inactive" as const),
                    );
                    const selected = primaryId === nodeId;
                    // Artifacts are keyed by definition node, not execution scope.
                    const artifactCount = isLoop
                      ? 0
                      : (artifactCountByNode[nodeId] ?? 0);
                    const duration = stateDuration(state);
                    const retryWait =
                      state?.status === "retry_waiting"
                        ? state.retryWait
                        : undefined;
                    const stateLabel = notRun
                      ? t("workflowRun.theater.notRunThisRound")
                      : retryWait !== undefined
                        ? retryWaitAttemptText(t, retryWait)
                        : t(tone.labelKey);
                    return (
                      <button
                        key={nodeId}
                        type="button"
                        data-path-node={nodeId}
                        aria-current={selected ? "step" : undefined}
                        aria-label={`${node.data.title}: ${stateLabel}`}
                        onClick={() => onFocusNode(nodeId)}
                        className={cn(
                          "flex min-w-36 max-w-48 cursor-pointer items-center gap-2 rounded-lg border bg-[var(--wf-surface-card)]/90 px-2.5 py-2 text-left transition-colors",
                          selected
                            ? "border-violet-500/45 shadow-sm"
                            : retryWait !== undefined
                              ? "border-orange-500/40 hover:border-orange-500/55"
                              : "border-border/65 hover:border-violet-500/30",
                          notRun && "opacity-60",
                        )}
                      >
                        <RunStatusMark
                          status={state?.status ?? "inactive"}
                          quiet
                        />
                        <span className="min-w-0 flex-1">
                          <span className="block truncate text-xs font-medium leading-snug">
                            {node.data.title}
                          </span>
                          {retryWait !== undefined ? (
                            <RunRetryWaitLabel
                              wait={retryWait}
                              variant="compact"
                              className="mt-0.5 block text-[11px] tabular-nums text-orange-700 dark:text-orange-300"
                            />
                          ) : (
                            duration !== null && (
                              <span className="mt-0.5 block text-[11px] tabular-nums text-muted-foreground">
                                {duration}
                              </span>
                            )
                          )}
                        </span>
                        {artifactCount > 0 && (
                          <span className="text-[11px] tabular-nums text-muted-foreground">
                            {artifactCount}
                          </span>
                        )}
                      </button>
                    );
                  })}
                </div>
              </li>
            ))}
          </ol>
        </div>
      )}
    </section>
  );
}

/** Formats one completed member state's elapsed duration when both endpoints exist. */
function stateDuration(state: GraphWorkflowNodeState | null): string | null {
  if (state?.startedAt === undefined || state.finishedAt === undefined) {
    return null;
  }
  const startedAt = Date.parse(state.startedAt);
  const finishedAt = Date.parse(state.finishedAt);
  if (!Number.isFinite(startedAt) || !Number.isFinite(finishedAt)) {
    return null;
  }
  return formatElapsedDuration(finishedAt - startedAt);
}

/** Resolves only the requested round so an older/newer result cannot leak into the view. */
function stateForRound(
  run: GraphWorkflowRun,
  nodeId: string,
  round: number | null,
): GraphWorkflowNodeState | null {
  if (round === null) {
    return run.nodeStates[nodeId] ?? null;
  }
  return (
    run.roundStates?.[nodeId]?.find((state) => state.iteration === round) ??
    null
  );
}

/** Provides the visible and accessible label for one structural phase. */
function phaseLabel(
  t: ReturnType<typeof useTranslation>["t"],
  kind: RunPathRegionStage["phases"][number]["kind"],
  count: number,
): string {
  if (kind === "parallel") {
    return t("workflowRun.theater.parallelGroup", { count });
  }
  if (kind === "conditional") {
    return t("workflowRun.theater.conditionalGroup", { count });
  }
  return t("workflowRun.theater.sequentialGroup");
}

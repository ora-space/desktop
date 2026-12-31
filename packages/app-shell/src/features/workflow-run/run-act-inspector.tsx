import { StageBadge } from "../workflow-editor/workflow-stage-navigation";
import { needsExecutorChoice } from "../../state/data/workflow-executor";
import { useEffect, useState } from "react";
import { hashKey } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { Button, Input, Spinner, Textarea, cn } from "@ora/ui";
import {
  IconLayoutSidebarRightCollapse,
  IconSparkles,
} from "@tabler/icons-react";
import { createMockWorkflowNodeType } from "@ora/workflow-mock";
import { formatRunClock } from "../../lib/format";
import { formatWorkflowNodeOutput } from "./format-node-output";
import {
  conditionBranchesSummary,
  createWorkflowSummaryLabels,
  getNodeMetadata,
  junctionFailureStrategyLabel,
  junctionWaitStrategyLabel,
} from "../workflow-node-chrome";
import { resolveAgentRetryDisplay } from "./agent-config-display";
import { isAwaitingExecutor } from "./agent-config-display";
import { RunActAgentConfig } from "./run-act-agent-config";
import { RunTaskVerdict } from "./run-task-verdict";
import { RunActArtifacts } from "./run-act-artifacts";
import { RunActFailedAttempts } from "./run-act-failed-attempts";
import { RunDebugAttempt } from "./run-debug-attempt";
import { RunDebugEdit } from "./run-debug-edit";
import type {
  GetWorkflowDebugContextRequest,
  PendingWorkflowDebugTarget,
} from "@ora/contracts";
import { RunActFileChanges } from "./run-act-file-changes";
import { RunActHandoff } from "./run-act-handoff";
import { RunLoopRoundHistory } from "./run-loop-round-history";
import { RunRetryWaitLabel } from "./run-retry-wait-label";
import { RunStatusBadge } from "./run-status-mark";
import { RunSelectableText, RunTextBlock } from "./run-text";
import { useDiagnoseWorkflowNodeFailure } from "../../state/data/workflow-runs";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import type {
  GraphWorkflowNodeState,
  GraphWorkflowRunStatus,
  GraphWorkflowRound,
  GraphWorkflowSnapshotNodePatch,
  WorkflowArtifact,
  WorkflowNodeData,
  WorkflowNodeFileChange,
  WorkflowVariableValueType,
} from "@ora/workflow-runtime";
import {
  HINT_PROMISES_INJECTION_KINDS,
  NODE_FAILURE_KINDS,
  PROMPT_INJECTED_FAILURE_KINDS,
} from "./node-failure-kinds";

const KNOWN_NODE_FAILURE_KINDS = new Set<string>(NODE_FAILURE_KINDS);

interface RunActInspectorProps {
  archived?: boolean;
  onDebugSessionChange?: (open: boolean) => void;
  runId?: string;
  pendingPosition?: PendingWorkflowDebugTarget;
  nodeId: string | null;
  data: WorkflowNodeData | null;
  state: GraphWorkflowNodeState | null;
  /** Per-round states of composite-region nodes, keyed by node id. */
  roundStates?: Record<string, GraphWorkflowNodeState[]>;
  /** Currently viewed round; `null` shows the node-level (latest) state. */
  selectedRound: number | null;
  onRoundChange: (round: number | null) => void;
  /** Region navigation owns round selection when false, avoiding duplicate controls. */
  showRoundSelector?: boolean;
  artifacts: WorkflowArtifact[];
  revealedArtifactId: string | null;
  loopRounds?: GraphWorkflowRound[];
  loopChildTitles?: Record<string, string>;
  selectedLoopRoundId?: string | null;
  onSelectedLoopRoundChange?: (roundId: string) => void;
  /**
   * When true, description and a human-approval prompt are editable for this run only
   * (`pending` overrides on the frozen snapshot).
   */
  editable?: boolean;
  onPatchNode?: (patch: GraphWorkflowSnapshotNodePatch) => void;
  /**
   * When provided, the Start prompt edits a local draft instead of patching on every keystroke
   * and a save bar commits it once. `instructionDraft` stays `null` until the user types, so the
   * field falls back to the snapshot input until then.
   */
  instructionDraft?: string | null;
  variableDraft?: Record<string, unknown> | null;
  onInstructionDraftChange?: (value: string) => void;
  onVariableDraftChange?: (name: string, value: unknown) => void;
  onSaveInstruction?: () => void;
  onDiscardInstructionDraft?: () => void;
  instructionSavePending?: boolean;
  /** Fallback close action when no stage card can host the persistent toggle. */
  onClose?: () => void;
  runStatus?: GraphWorkflowRunStatus;
  runSnapshotId?: string;
}

/** Formats an optional typed Start value for the compact read-only summary. */
function formatInputVariableValue(value: unknown): string {
  if (value === undefined || value === null) {
    return "—";
  }
  return typeof value === "string" ? value : JSON.stringify(value);
}

/** Keeps an intentionally cleared run-time value visually empty while it is being edited. */
function inputVariableDraftText(value: unknown): string {
  return value === undefined || value === null
    ? ""
    : formatInputVariableValue(value);
}

/** Parses a run-time Start value while preserving an empty field as an explicit clear. */
function parseInputVariableValue(
  text: string,
  valueType: WorkflowVariableValueType,
): unknown {
  if (text === "") {
    return null;
  }
  if (valueType === "string") {
    return text;
  }
  if (valueType === "boolean") {
    return text === "true" ? true : text === "false" ? false : text;
  }
  if (valueType === "integer" || valueType === "number") {
    const value = Number(text);
    return Number.isFinite(value) ? value : text;
  }
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return text;
  }
}

/**
 * Theater companion rail: read-only settings-parity configuration plus
 * execution metrics and artifacts.
 */
export function RunActInspector(props: RunActInspectorProps) {
  return <Inspector key={props.runId} {...props} />;
}

function Inspector({
  onDebugSessionChange,
  runId,
  pendingPosition,
  nodeId,
  data,
  state,
  roundStates,
  selectedRound,
  onRoundChange,
  showRoundSelector = true,
  artifacts,
  revealedArtifactId,
  loopRounds = [],
  loopChildTitles = {},
  selectedLoopRoundId,
  onSelectedLoopRoundChange,
  editable = false,
  onPatchNode,
  instructionDraft,
  variableDraft,
  onInstructionDraftChange,
  onVariableDraftChange,
  onSaveInstruction,
  onDiscardInstructionDraft,
  instructionSavePending = false,
  onClose,
  runStatus,
  runSnapshotId,
  archived = false,
}: RunActInspectorProps) {
  const { t } = useTranslation();
  // Region nodes hold one state per round; the round strip lets the viewer switch rounds.
  const rounds =
    nodeId !== null && roundStates !== undefined
      ? (roundStates[nodeId] ?? [])
      : [];
  const effectiveState =
    selectedRound === null || rounds.length === 0
      ? state
      : (rounds.find((round) => round.iteration === selectedRound) ?? state);
  // The node's incremental worktree changes arrive in its run payload, captured by the engine.
  const fileChanges = effectiveState?.fileChanges ?? [];

  const [session, setSession] = useState<{
    id: string;
    target: GetWorkflowDebugContextRequest;
  }>();
  const editing = session !== undefined;
  useEffect(() => {
    onDebugSessionChange?.(editing);
  }, [editing, onDebugSessionChange]);
  const target =
    !archived &&
    runId &&
    runStatus &&
    runStatus !== "pending" &&
    nodeId &&
    data &&
    effectiveState &&
    ["agent", "condition", "loop", "iteration", "script"].includes(data.kind)
      ? effectiveState.nodeRunId
        ? { runId, nodeRunId: effectiveState.nodeRunId }
        : pendingPosition && { runId, pendingTarget: pendingPosition }
      : undefined;
  if (!archived && session) {
    return (
      <aside
        aria-label={t("workflowRun.inspector.label")}
        className="min-w-0 flex-1 overflow-y-auto bg-[var(--wf-surface-card)] p-4 [scrollbar-color:color-mix(in_oklab,var(--muted-foreground)_45%,transparent)_transparent] [scrollbar-width:thin] dark:scheme-dark"
      >
        <RunDebugEdit
          key={session.id}
          target={session.target}
          selectionChanged={hashKey([target]) !== hashKey([session.target])}
          onClose={() => setSession(undefined)}
        />
      </aside>
    );
  }

  if (nodeId === null || data === null || state === null) {
    return (
      <aside
        className="flex min-h-0 min-w-0 flex-1 flex-col bg-[var(--wf-surface-card)]"
        aria-label={t("workflowRun.inspector.label")}
      >
        <InspectorHeader
          title={t("workflowRun.inspector.title")}
          subtitle={t("workflowRun.inspector.selectHint")}
          onClose={onClose}
        />
        <div className="flex flex-1 flex-col items-center justify-center px-6 text-center">
          <span className="mb-3 flex size-10 items-center justify-center rounded-xl bg-muted">
            <IconSparkles className="size-5 text-muted-foreground" />
          </span>
          <p className="text-xs font-medium">
            {t("workflowRun.inspector.empty")}
          </p>
          <p className="mt-1 text-[11px] leading-5 text-muted-foreground">
            {t("workflowRun.inspector.emptyHint")}
          </p>
        </div>
      </aside>
    );
  }

  return (
    <RunActInspectorPanel
      inspectedRunId={runId}
      onEdit={
        target
          ? () => setSession({ id: crypto.randomUUID(), target })
          : undefined
      }
      nodeId={nodeId}
      data={data}
      state={effectiveState ?? state}
      rounds={rounds}
      selectedRound={selectedRound}
      onRoundChange={onRoundChange}
      showRoundSelector={showRoundSelector}
      artifacts={artifacts}
      revealedArtifactId={revealedArtifactId}
      loopRounds={loopRounds}
      loopChildTitles={loopChildTitles}
      selectedLoopRoundId={selectedLoopRoundId}
      onSelectedLoopRoundChange={onSelectedLoopRoundChange}
      editable={editable}
      onPatchNode={onPatchNode}
      instructionDraft={instructionDraft}
      variableDraft={variableDraft}
      onInstructionDraftChange={onInstructionDraftChange}
      onVariableDraftChange={onVariableDraftChange}
      onSaveInstruction={onSaveInstruction}
      onDiscardInstructionDraft={onDiscardInstructionDraft}
      instructionSavePending={instructionSavePending}
      fileChanges={fileChanges}
      onClose={onClose}
      runStatus={runStatus}
      runSnapshotId={runSnapshotId}
    />
  );
}

function RunActInspectorPanel({
  inspectedRunId,
  onEdit,
  nodeId,
  data,
  state,
  rounds,
  selectedRound,
  onRoundChange,
  showRoundSelector,
  artifacts,
  revealedArtifactId,
  loopRounds,
  loopChildTitles,
  selectedLoopRoundId,
  onSelectedLoopRoundChange,
  editable,
  onPatchNode,
  instructionDraft,
  variableDraft,
  onInstructionDraftChange,
  onVariableDraftChange,
  onSaveInstruction,
  onDiscardInstructionDraft,
  instructionSavePending,
  fileChanges,
  onClose,
  runStatus,
  runSnapshotId,
}: {
  inspectedRunId?: string;
  onEdit?: () => void;
  nodeId: string;
  data: WorkflowNodeData;
  state: GraphWorkflowNodeState;
  rounds: GraphWorkflowNodeState[];
  selectedRound: number | null;
  onRoundChange: (round: number | null) => void;
  showRoundSelector: boolean;
  artifacts: WorkflowArtifact[];
  revealedArtifactId: string | null;
  loopRounds: GraphWorkflowRound[];
  loopChildTitles: Record<string, string>;
  selectedLoopRoundId?: string | null;
  onSelectedLoopRoundChange?: (roundId: string) => void;
  editable: boolean;
  onPatchNode?: (patch: GraphWorkflowSnapshotNodePatch) => void;
  instructionDraft?: string | null;
  variableDraft?: Record<string, unknown> | null;
  onInstructionDraftChange?: (value: string) => void;
  onVariableDraftChange?: (name: string, value: unknown) => void;
  onSaveInstruction?: () => void;
  onDiscardInstructionDraft?: () => void;
  instructionSavePending?: boolean;
  fileChanges: WorkflowNodeFileChange[];
  onClose?: () => void;
  runStatus?: GraphWorkflowRunStatus;
  runSnapshotId?: string;
}) {
  const { i18n, t } = useTranslation();
  const [inspectorTab, setInspectorTab] = useState<"details" | "handoff">(
    "details",
  );
  const runId = useWorkspaceSelectionStore((s) => s.selection.workflowRunId);
  const diagnose = useDiagnoseWorkflowNodeFailure();
  const showContractError = useContractErrorToast();
  const locale =
    i18n.resolvedLanguage === "en-US" ? ("en-US" as const) : ("zh-CN" as const);
  const nodeType = createMockWorkflowNodeType(data.kind, locale);
  const metadata = getNodeMetadata(data.kind);
  const Icon = metadata.icon;
  const summaryLabels = createWorkflowSummaryLabels(locale);
  const toolParameters = data.toolParameters ?? [];
  const completedAgentOutput =
    data.kind === "agent" && state.status === "succeeded"
      ? state.output?.summary
      : undefined;
  // A waiting retry has not started; showing a time range would suggest it is already running.
  const timingRange =
    state.status !== "retry_waiting" &&
    (state.startedAt !== undefined || state.finishedAt !== undefined)
      ? [
          state.startedAt !== undefined
            ? formatRunClock(state.startedAt, locale)
            : "—",
          state.finishedAt !== undefined
            ? formatRunClock(state.finishedAt, locale)
            : "—",
        ].join(" — ")
      : null;
  // `auto_retry` marks the retry that scheduled this row; that retry only ran if the row started.
  // A wait that ended early (cancel, run failure, app restart) must not count as a retry.
  const retryNeverStarted =
    state.autoRetry !== undefined &&
    state.startedAt === undefined &&
    state.status !== "retry_waiting";
  const startedAutoRetries =
    state.autoRetry === undefined
      ? 0
      : state.autoRetry.retry - (state.startedAt === undefined ? 1 : 0);
  // A recorded contract is rendered as-is: `normalizeWorkflowAgentConfig` reads JSON `null` as
  // "no bindings", so this only decides whether the node has a section to show.
  const agentConfig = data.agentConfig;
  const unavailable =
    state.executorRoute?.reason === "unavailable" &&
    !state.effectiveExecutor &&
    !state.executorRoute.skipped.some((item) => item.reason === "capability");
  // An agent whose retry policy is on failed at once: say that this kind of failure is not
  // retried, so the policy does not look broken. Rows without the recorded flag say nothing.
  const failureKindNotRetried =
    agentConfig != null &&
    resolveAgentRetryDisplay(agentConfig).kind === "enabled" &&
    state.errorDetail?.autoRetryable === false;
  // A kind that is normally injected but was recorded without injection comes from a run
  // created with failure injection off: no hint may promise the agent hears about it.
  const injectionSwitchedOff =
    state.errorDetail != null &&
    PROMPT_INJECTED_FAILURE_KINDS.has(state.errorDetail.kind) &&
    state.errorDetail.injectsPreviousFailure === false;
  const hasHandoffTab =
    data.kind === "agent" &&
    (state.handoff !== undefined || data.agentConfig?.handoff === true);
  const canEdit = editable && onPatchNode !== undefined;
  const promptLabel = nodeType.configFields.includes("initialPrompt")
    ? t("settings.workflow.field.initialPrompt")
    : nodeType.configFields.includes("approvalPrompt")
      ? t("settings.workflow.field.approvalPrompt")
      : null;
  const promptValue =
    data.kind === "start" ? (data.input ?? "") : (data.instruction ?? "");

  return (
    <aside
      className="flex min-h-0 min-w-0 flex-1 flex-col bg-[var(--wf-surface-card)]"
      aria-label={t("workflowRun.inspector.label")}
    >
      {showRoundSelector && rounds.length > 1 && (
        <div
          className="flex items-center gap-1 overflow-x-auto border-b border-border px-3 py-2"
          role="tablist"
          aria-label={t("workflowRun.inspector.rounds")}
        >
          {rounds.map((round) => {
            const roundIndex = round.iteration ?? 0;
            const active = selectedRound === roundIndex;
            return (
              <button
                key={roundIndex}
                type="button"
                role="tab"
                aria-selected={active}
                className={cn(
                  "flex shrink-0 items-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium tabular-nums transition-colors",
                  active
                    ? "bg-violet-500/15 text-violet-700 dark:text-violet-300"
                    : "text-muted-foreground hover:bg-muted",
                )}
                onClick={() => onRoundChange(roundIndex)}
              >
                R{roundIndex + 1}
                <span
                  className={cn(
                    "inline-block size-1.5 rounded-full",
                    round.status === "succeeded" && "bg-emerald-500",
                    round.status === "failed" && "bg-destructive",
                    round.status === "running" &&
                      "bg-sky-500 theater-live-breathe",
                    (round.status === "idle" ||
                      round.status === "inactive" ||
                      round.status === "cancelled") &&
                      "bg-muted-foreground/40",
                    (round.status === "awaiting_input" ||
                      round.status === "task_blocked") &&
                      "bg-amber-500",
                    round.status === "retry_waiting" && "bg-orange-500",
                  )}
                />
              </button>
            );
          })}
        </div>
      )}
      <div className="border-b border-border/70 px-4 py-3">
        <div className="flex items-center gap-2.5">
          <span
            className={cn(
              "flex size-8 shrink-0 items-center justify-center rounded-[8px]",
              metadata.tone,
            )}
          >
            <Icon className="size-4" />
          </span>
          <h3 className="min-w-0 flex-1 truncate font-sans text-[14px] font-semibold">
            {data.title}
          </h3>
          <RunStatusBadge status={state.status} quiet className="shrink-0" />
          {onClose !== undefined && (
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              className="shrink-0 cursor-pointer"
              aria-label={t("workflowRun.inspector.collapse")}
              onClick={onClose}
            >
              <IconLayoutSidebarRightCollapse className="size-4" />
            </Button>
          )}
        </div>
        {nodeId && (
          <div className="mt-1.5 empty:hidden">
            <StageBadge inline id={nodeId} />
          </div>
        )}
        {data.description.trim() !== "" && (
          <p className="mt-1.5 truncate text-[11.5px] text-muted-foreground">
            {data.description}
          </p>
        )}
        {state.status === "retry_waiting" && state.retryWait !== undefined && (
          <p className="mt-1.5 text-[11.5px] font-medium tabular-nums text-orange-700 dark:text-orange-300">
            <RunRetryWaitLabel wait={state.retryWait} />
          </p>
        )}
        {state.snapshotId != null &&
          runSnapshotId != null &&
          state.snapshotId !== runSnapshotId && (
            <p className="mt-1.5 text-[11px] text-muted-foreground">
              {t("workflowRun.nodeFromOlderSnapshotHint")}
            </p>
          )}
      </div>

      {hasHandoffTab && (
        <div className="border-b border-border/70 px-4 py-2">
          <div
            role="tablist"
            aria-label={t("workflowRun.inspector.title")}
            className="inline-flex items-center rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] p-0.5"
          >
            <button
              type="button"
              role="tab"
              data-testid="inspector-tab-details"
              aria-selected={inspectorTab === "details"}
              className={cn(
                "cursor-pointer rounded-[var(--wf-radius-chip)] px-2.5 py-1 text-[11.5px] font-medium transition-colors",
                inspectorTab === "details"
                  ? "bg-[var(--wf-surface-card)] text-foreground shadow-2xs"
                  : "text-muted-foreground hover:text-foreground",
              )}
              onClick={() => setInspectorTab("details")}
            >
              {t("workflowRun.handoff.detailsTab")}
            </button>
            <button
              type="button"
              role="tab"
              data-testid="inspector-tab-handoff"
              aria-selected={inspectorTab === "handoff"}
              className={cn(
                "cursor-pointer rounded-[var(--wf-radius-chip)] px-2.5 py-1 text-[11.5px] font-medium transition-colors",
                inspectorTab === "handoff"
                  ? "bg-[var(--wf-surface-card)] text-foreground shadow-2xs"
                  : "text-muted-foreground hover:text-foreground",
              )}
              onClick={() => setInspectorTab("handoff")}
            >
              {t("workflowRun.handoff.tab")}
            </button>
          </div>
        </div>
      )}
      {hasHandoffTab && inspectorTab === "handoff" ? (
        <div className="min-h-0 flex-1 overflow-y-auto p-4 [scrollbar-color:color-mix(in_oklab,var(--muted-foreground)_45%,transparent)_transparent] [scrollbar-width:thin] dark:scheme-dark">
          <RunActHandoff handoff={state.handoff} />
        </div>
      ) : (
        <div className="min-h-0 flex-1 space-y-5 overflow-y-auto p-4 [scrollbar-color:color-mix(in_oklab,var(--muted-foreground)_45%,transparent)_transparent] [scrollbar-width:thin] dark:scheme-dark">
          <InspectorSection>
            {nodeType.configFields.includes("agent") && agentConfig != null && (
              <RunActAgentConfig
                unbound={isAwaitingExecutor(state)}
                config={
                  state.effectiveExecutor
                    ? { ...agentConfig, executor: state.effectiveExecutor }
                    : agentConfig
                }
              />
            )}
            {state.executorRoute && (
              <details className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/60 px-3 py-2 text-xs text-muted-foreground">
                <summary className="cursor-pointer font-medium text-foreground/85 hover:text-foreground">
                  {t("workflowRun.modelRoute")}
                </summary>
                <div className="mt-2 space-y-1 border-t border-border/50 pt-2 text-[11.5px]">
                  <p className="break-all">
                    {t("workflowRun.modelRequested")} ·{" "}
                    {needsExecutorChoice(state.executorRoute.requested)
                      ? "—"
                      : state.executorRoute.requested.agentCli +
                        " · " +
                        state.executorRoute.requested.modelId}
                  </p>
                  <p>
                    {t("workflowRun.route." + state.executorRoute.reason, {
                      defaultValue: "—",
                    })}
                  </p>
                  {state.executorRoute.skipped.map((item, index) => (
                    <p className="break-all" key={index}>
                      {item.agent} ·{" "}
                      {t("workflowRun.route." + item.reason, {
                        defaultValue: "—",
                      })}
                    </p>
                  ))}
                </div>
              </details>
            )}
            {state.taskVerdict && (
              <RunTaskVerdict
                key={state.nodeRunId}
                runId={
                  agentConfig?.interactive
                    ? undefined
                    : (inspectedRunId ?? runId ?? undefined)
                }
                nodeId={nodeId}
                nodeRunId={state.nodeRunId}
                verdict={state.taskVerdict}
                blocked={state.status === "task_blocked"}
              />
            )}
            {data.inputVariables !== undefined &&
              data.inputVariables.length > 0 &&
              (canEdit ? (
                <div className="space-y-2">
                  {data.inputVariables.map((variable) => {
                    const drafted =
                      variableDraft !== null &&
                      variableDraft !== undefined &&
                      Object.hasOwn(variableDraft, variable.name);
                    const value = drafted
                      ? variableDraft[variable.name]
                      : variable.value;
                    return (
                      <EditableField
                        key={variable.name}
                        id={`run-start-variable-${variable.name}`}
                        label={`${variable.name} (${variable.valueType})`}
                        value={inputVariableDraftText(value)}
                        onChange={(text) =>
                          onVariableDraftChange?.(
                            variable.name,
                            parseInputVariableValue(text, variable.valueType),
                          )
                        }
                      />
                    );
                  })}
                </div>
              ) : (
                <ReadOnlyField
                  label={t("settings.workflow.section.inputVariables")}
                  value={data.inputVariables
                    .map(
                      (variable) =>
                        `${variable.name} (${variable.valueType}) = ${formatInputVariableValue(variable.value)}`,
                    )
                    .join(", ")}
                  mono
                />
              ))}
            {nodeType.configFields.includes("tool") && (
              <>
                <ReadOnlyField
                  label={t("settings.workflow.field.tool")}
                  value={data.tool ?? "—"}
                  mono
                />
                {data.operation !== undefined && data.operation !== "" && (
                  <ReadOnlyField
                    label={t("settings.workflow.field.operation")}
                    value={summaryLabels.operationLabel(data.operation)}
                    mono
                  />
                )}
                {toolParameters.length > 0 && (
                  <ReadOnlyField
                    label={t("settings.workflow.section.parameters")}
                    value={toolParameters
                      .map(
                        (parameter) => `${parameter.key} = ${parameter.value}`,
                      )
                      .join(", ")}
                    mono
                  />
                )}
              </>
            )}
            {nodeType.configFields.includes("condition") && (
              <ReadOnlyField
                label={t("settings.workflow.field.condition")}
                value={
                  conditionBranchesSummary(data, summaryLabels, locale) ?? "—"
                }
                mono
              />
            )}
            {nodeType.configFields.includes("waitStrategy") &&
              data.waitStrategy !== undefined && (
                <ReadOnlyField
                  label={t("settings.workflow.field.waitStrategy")}
                  value={junctionWaitStrategyLabel(data.waitStrategy, t)}
                  mono
                />
              )}
            {nodeType.configFields.includes("failureStrategy") &&
              data.failureStrategy !== undefined && (
                <ReadOnlyField
                  label={t("settings.workflow.field.failureStrategy")}
                  value={junctionFailureStrategyLabel(data.failureStrategy, t)}
                  mono
                />
              )}
            {nodeType.configFields.includes("maxAttempts") &&
              data.maxAttempts !== undefined && (
                <ReadOnlyField
                  label={t("settings.workflow.field.maxAttempts")}
                  value={String(data.maxAttempts)}
                  mono
                />
              )}
            {nodeType.configFields.includes("exitCondition") &&
              data.exitCondition !== undefined &&
              data.exitCondition !== "" && (
                <ReadOnlyField
                  label={t("settings.workflow.field.exitCondition")}
                  value={data.exitCondition}
                  mono
                />
              )}
            {nodeType.configFields.includes("maxIterations") &&
              data.loopConfig !== undefined && (
                <ReadOnlyField
                  label={t("settings.workflow.field.maxIterations")}
                  value={String(data.loopConfig.maxIterations)}
                  mono
                />
              )}
            {nodeType.configFields.includes("loopInitialValue") &&
              data.loopConfig?.variables[0]?.initial.kind === "constant" && (
                <ReadOnlyField
                  label={t("settings.workflow.field.loopInitialValue")}
                  value={String(
                    data.loopConfig.variables[0].initial.value ?? "",
                  )}
                  mono
                />
              )}
            {promptLabel !== null &&
              (canEdit ? (
                <div className="space-y-1.5">
                  <EditableField
                    id={`run-node-instruction-${nodeId}`}
                    label={promptLabel}
                    value={instructionDraft ?? promptValue}
                    multiline
                    onChange={(value) => {
                      if (onSaveInstruction !== undefined) {
                        onInstructionDraftChange?.(value);
                      } else {
                        onPatchNode(
                          data.kind === "start"
                            ? { input: value }
                            : { instruction: value },
                        );
                      }
                    }}
                  />
                  {(instructionDraft !== null &&
                    instructionDraft !== undefined) ||
                  variableDraft !== null ? (
                    <div className="flex items-center justify-end gap-2">
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="cursor-pointer"
                        onClick={onDiscardInstructionDraft}
                      >
                        {t("workflowRun.inspector.discardDraft")}
                      </Button>
                      <Button
                        type="button"
                        size="sm"
                        className="cursor-pointer"
                        disabled={instructionSavePending}
                        onClick={onSaveInstruction}
                      >
                        {instructionSavePending
                          ? t("workflowRun.inspector.savingDraft")
                          : t("workflowRun.inspector.saveDraft")}
                      </Button>
                    </div>
                  ) : null}
                </div>
              ) : (
                <ReadOnlyField
                  label={promptLabel}
                  value={promptValue}
                  multiline
                />
              ))}
          </InspectorSection>

          <InspectorSection title={t("workflowRun.inspector.execution")}>
            {onEdit && (
              <Button size="sm" variant="outline" onClick={onEdit}>
                {t("workflowRun.debug.edit")}
              </Button>
            )}
            {state.nodeRunId &&
              (inspectedRunId ? (
                <RunDebugAttempt
                  key={state.nodeRunId}
                  runId={inspectedRunId}
                  nodeRunId={state.nodeRunId}
                />
              ) : (
                <ReadOnlyField
                  label={t("workflowRun.inspector.attemptId")}
                  value={state.nodeRunId}
                  mono
                />
              ))}
            {(data.kind === "output" || data.kind === "script") &&
              state.output?.summary !== undefined && (
                <ReadOnlyField
                  label={t("workflowRun.inspector.output")}
                  value={formatWorkflowNodeOutput(state.output.summary)}
                  mono
                  multiline
                />
              )}
            {timingRange !== null && (
              <div className="flex items-center justify-between gap-2 rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/60 px-3 py-2 text-[11px]">
                <span className="text-muted-foreground">
                  {t("workflowRun.theater.timing")}
                </span>
                <span className="font-mono tabular-nums text-foreground/90">
                  {timingRange}
                </span>
              </div>
            )}
            {state.retryAbandoned === true && (
              <p className="text-[11px] leading-5 text-muted-foreground">
                {t("workflowRun.retry.abandoned")}
              </p>
            )}
            {state.retryAbandoned !== true &&
              state.errorMessage !== undefined &&
              state.errorMessage !== "" && (
                <div
                  role="alert"
                  className="rounded-lg border border-destructive/30 bg-destructive/5 px-3 py-2 text-[11px] leading-5 text-destructive"
                >
                  {state.errorDetail != null && (
                    <RunSelectableText className="mb-2 space-y-1">
                      <p className="font-medium">
                        {KNOWN_NODE_FAILURE_KINDS.has(state.errorDetail.kind)
                          ? t(`workflowRun.errorKind.${state.errorDetail.kind}`)
                          : state.errorDetail.kind}
                      </p>
                      {KNOWN_NODE_FAILURE_KINDS.has(state.errorDetail.kind) && (
                        <p>
                          {t(
                            unavailable &&
                              state.errorDetail.kind ===
                                "workflow_model_not_found"
                              ? "workflowRun.route.recover"
                              : injectionSwitchedOff &&
                                  HINT_PROMISES_INJECTION_KINDS.has(
                                    state.errorDetail.kind,
                                  )
                                ? `workflowRun.errorHintWithoutInjection.${state.errorDetail.kind}`
                                : `workflowRun.errorHint.${state.errorDetail.kind}`,
                          )}
                        </p>
                      )}
                      <p>
                        {t("workflowRun.errorAttempt", {
                          count: state.errorDetail.attempt,
                        })}
                      </p>
                      {failureKindNotRetried && (
                        <p>
                          {t(
                            state.effectiveExecutor
                              ? "workflowRun.retry.bound"
                              : "workflowRun.retry.kindNotRetried",
                          )}
                        </p>
                      )}
                      {state.errorDetail.resumable === false &&
                        state.errorDetail.injectsPreviousFailure === true && (
                          <p>{t("workflowRun.errorInjectedResumeHint")}</p>
                        )}
                      {injectionSwitchedOff && (
                        <p>
                          {t("workflowRun.errorResumeWithoutInjectionHint")}
                        </p>
                      )}
                      {state.errorDetail.resumable === false &&
                        state.errorDetail.injectsPreviousFailure !== true &&
                        !injectionSwitchedOff && (
                          <p>{t("workflowRun.errorNotResumableHint")}</p>
                        )}
                    </RunSelectableText>
                  )}
                  <RunTextBlock
                    label={t("workflowRun.text.error")}
                    showLabel={false}
                    text={
                      unavailable && state.errorMessage.includes("@auto")
                        ? t("workflowRun.route.unavailable")
                        : state.errorMessage
                    }
                    className="max-h-80"
                  />
                </div>
              )}
            {state.status === "failed" && startedAutoRetries > 0 && (
              <p className="text-[11px] font-medium text-orange-700 dark:text-orange-300">
                {t("workflowRun.retry.exhausted", {
                  count: startedAutoRetries,
                })}
              </p>
            )}
            {retryNeverStarted && state.retryAbandoned !== true && (
              <p className="text-[11px] leading-5 text-muted-foreground">
                {t("workflowRun.retry.notStarted")}
              </p>
            )}
            {(state.status === "failed" || state.status === "cancelled") &&
              (runStatus === "failed" || runStatus === "cancelled") && (
                <p className="text-[11px] text-muted-foreground">
                  {t("workflowRun.resumeFromTopHint")}
                </p>
              )}
            {state.injectedFailureContext !== undefined &&
              state.injectedFailureContext !== "" && (
                <details className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/60 px-3 py-2">
                  <summary className="cursor-pointer text-[11.5px] font-medium text-foreground/85 hover:text-foreground">
                    {t("workflowRun.injectedFailure.title")}
                  </summary>
                  <RunTextBlock
                    label={t("workflowRun.injectedFailure.title")}
                    showLabel={false}
                    text={state.injectedFailureContext}
                    className="mt-2 max-h-80 font-mono text-[11px] leading-5"
                  />
                </details>
              )}
            {state.status === "failed" &&
            data.kind === "agent" &&
            (!state.executorRoute || state.effectiveExecutor) &&
            runId != null ? (
              <div className="space-y-2">
                {state.aiDiagnosis != null ? (
                  <div className="rounded-lg border border-border px-3 py-2">
                    <h5 className="text-[11px] font-medium">
                      {t("workflowRun.aiDiagnosis.title", {
                        model: state.aiDiagnosis.model,
                      })}
                    </h5>
                    <RunTextBlock
                      label={t("workflowRun.aiDiagnosis.title", {
                        model: state.aiDiagnosis.model,
                      })}
                      showLabel={false}
                      text={state.aiDiagnosis.text}
                      className="mt-1 max-h-80 text-[11px] leading-5"
                    />
                    <p className="mt-2 text-[10px] text-muted-foreground">
                      {t("workflowRun.aiDiagnosis.disclaimer")}
                    </p>
                  </div>
                ) : null}
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="cursor-pointer"
                  disabled={diagnose.isPending}
                  onClick={() => {
                    diagnose.mutate(
                      { runId, nodeId },
                      { onError: (error) => showContractError(error) },
                    );
                  }}
                >
                  {diagnose.isPending ? (
                    <>
                      <Spinner className="size-3.5" />
                      {t("workflowRun.aiDiagnosis.running")}
                    </>
                  ) : state.aiDiagnosis != null ? (
                    t("workflowRun.aiDiagnosis.rerun")
                  ) : (
                    t("workflowRun.aiDiagnosis.run")
                  )}
                </Button>
              </div>
            ) : null}
          </InspectorSection>

          <RunActFailedAttempts attempts={state.failedAttempts} />

          {data.kind === "loop" && (
            <InspectorSection title={t("workflowRun.loopRounds.title")}>
              <RunLoopRoundHistory
                rounds={loopRounds}
                nodeTitles={loopChildTitles}
                selectedRoundId={selectedLoopRoundId}
                onSelectedRoundChange={onSelectedLoopRoundChange}
              />
            </InspectorSection>
          )}

          <InspectorSection title={t("workflowRun.artifacts.title")}>
            {completedAgentOutput !== undefined && (
              <RunTextBlock
                label={t("workflowRun.inspector.output")}
                showLabel={false}
                text={formatWorkflowNodeOutput(completedAgentOutput)}
                className="mb-3 max-h-80 rounded-lg border border-border/60 bg-muted/20 p-3 font-mono text-xs leading-5"
              />
            )}
            {state.fileChangesStatus === "unavailable" && (
              <p className="text-[11px] leading-5 text-muted-foreground">
                {t("workflowRun.field.fileChangesUnavailable")}
              </p>
            )}
            {fileChanges.length > 0 && (
              <RunActFileChanges files={fileChanges} />
            )}
            {artifacts.length > 0 && (
              <RunActArtifacts
                artifacts={artifacts}
                revealedId={revealedArtifactId}
                embedded
              />
            )}
            {state.fileChangesStatus !== "unavailable" &&
              fileChanges.length === 0 &&
              artifacts.length === 0 &&
              completedAgentOutput === undefined && (
                <p className="text-[11px] leading-5 text-muted-foreground">
                  {t("workflowRun.artifacts.empty")}
                </p>
              )}
          </InspectorSection>
        </div>
      )}
    </aside>
  );
}

function InspectorHeader({
  title,
  subtitle,
  onClose,
}: {
  title: string;
  subtitle: string;
  onClose?: () => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="flex items-start gap-2 px-4 py-3">
      <div className="min-w-0 flex-1">
        <h3 className="font-sans text-xs font-semibold">{title}</h3>
        <p className="mt-1 text-[11px] text-muted-foreground">{subtitle}</p>
      </div>
      {onClose !== undefined && (
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          className="shrink-0 cursor-pointer"
          aria-label={t("workflowRun.inspector.collapse")}
          onClick={onClose}
        >
          <IconLayoutSidebarRightCollapse className="size-4" />
        </Button>
      )}
    </div>
  );
}

function InspectorSection({
  title,
  children,
}: {
  title?: string;
  children: React.ReactNode;
}) {
  return (
    <section className="space-y-2.5 border-t border-border/60 pt-4 first:border-t-0 first:pt-0">
      {title !== undefined && (
        <h4 className="text-[12px] font-semibold text-foreground/85">
          {title}
        </h4>
      )}
      <div className="space-y-2.5">{children}</div>
    </section>
  );
}

function EditableField({
  id,
  label,
  value,
  multiline = false,
  onChange,
}: {
  id: string;
  label: string;
  value: string;
  multiline?: boolean;
  onChange: (value: string) => void;
}) {
  return (
    <div className="space-y-1">
      <label htmlFor={id} className="text-[11px] text-muted-foreground">
        {label}
      </label>
      {multiline ? (
        <Textarea
          id={id}
          value={value}
          rows={4}
          className="min-h-24 resize-y text-xs leading-5"
          onChange={(event) => onChange(event.target.value)}
        />
      ) : (
        <Input
          id={id}
          value={value}
          className="h-9 text-xs"
          onChange={(event) => onChange(event.target.value)}
        />
      )}
    </div>
  );
}

function ReadOnlyField({
  label,
  value,
  mono = false,
  multiline = false,
}: {
  label: string;
  value: string;
  mono?: boolean;
  multiline?: boolean;
}) {
  const fieldClass = cn(
    "rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/70 px-3 py-2 text-xs text-foreground/90",
    mono && "font-mono text-[11px]",
  );

  if (multiline) {
    return (
      <RunTextBlock
        label={label}
        text={value}
        className={cn(fieldClass, "max-h-64 leading-5")}
      />
    );
  }

  return (
    <div className="space-y-1">
      <p className="text-[11px] text-muted-foreground">{label}</p>
      <RunSelectableText className={cn(fieldClass, "break-words")}>
        {value.trim() === "" ? "—" : value}
      </RunSelectableText>
    </div>
  );
}

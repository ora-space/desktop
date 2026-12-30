import { useMemo, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Badge, cn } from "@ora/ui";
import { RunInspectorToggle } from "./run-inspector-toggle";
import { createMockWorkflowNodeType } from "@ora/workflow-mock";
import { formatElapsedDuration, formatRunClock } from "../../lib/format";
import {
  formatWorkflowNodeOutput,
  isStructuredWorkflowNodeOutput,
} from "./format-node-output";
import { useAgentCatalog } from "../../state/hooks/use-agent-catalog";
import {
  AgentExecutionModeMark,
  WorkflowNodeCardShell,
} from "../workflow-node-chrome";
import {
  isAwaitingExecutor,
  resolveTheaterActDetail,
  resolveTheaterActDetailKind,
  resolveTheaterActInstruction,
} from "./agent-config-display";
import {
  RunActSessionDock,
  type ActSessionDockTone,
} from "./run-act-session-dock";
import { RunStatusBadge } from "./run-status-mark";
import { RunMarkdownBlock, RunSelectableText, RunTextBlock } from "./run-text";
import { isNodeWorking, runStatusTone } from "./run-status-style";
import { abnormalParkBadge } from "./run-node-completion";
import { RunNodeSessionChat } from "./run-node-session-chat";
import { RunRetryWaitLabel } from "./run-retry-wait-label";
import type {
  GraphWorkflowNodeState,
  WorkflowNodeConversationItem,
  WorkflowNodeData,
} from "@ora/workflow-runtime";
import "./theater-motion.css";
import { RunConditionStage } from "./run-condition-stage";

const STAGE_LABEL_CLASS = "text-[11.5px] font-medium text-muted-foreground";

/** One stage section: label row plus content, on the inset workflow surface. */
const STAGE_SECTION_CLASS =
  "rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/70 px-4 py-3";

interface RunTheaterActCardProps {
  /** Loop history displays only committed output; token streams remain inside the session dock. */
  showCompletedOutput?: boolean;
  data: WorkflowNodeData;
  state: GraphWorkflowNodeState;
  /** Run identifier used by an interactive node's explicit completion action. */
  runId?: string;
  /** Node identifier used by an interactive node's explicit completion action. */
  nodeId?: string;
  /** Soft emphasis when this act is live (running / awaiting). */
  live: boolean;
  /** Glanceable outcome count; detail lives in the act inspector. */
  artifactCount?: number;
  /** Large primary stage vs secondary parallel card. */
  variant?: "stage" | "compact";
  /** Whether the companion inspector is currently expanded. */
  inspectorOpen?: boolean;
  /** Toggles the companion inspector from the dedicated header control. */
  onToggleInspector?: () => void;
  /** Stronger stage presence when this card is the focused parallel act. */
  emphasized?: boolean;
  /**
   * HITL surface for this act. Prefer the render form so the session dock can
   * live inside HITL chrome; a plain node falls back to a shared action strip.
   */
  interaction?:
    ReactNode | ((slots: { accessory: ReactNode | null }) => ReactNode);
  /** Filtered node session items; secondary activity is disclosed in-place. */
  conversation?: WorkflowNodeConversationItem[];
  /** Parallel peers opt in only for the focused card to keep carousel gestures stable. */
  conversationEnabled?: boolean;
  /** Controlled session-dock open state (workspace lifts this across view remounts). */
  conversationOpen?: boolean;
  onConversationOpenChange?: (open: boolean) => void;
  /** Lets the workspace move an open session dock after interactive completion. */
  onNodeCompleted?: (nodeId: string) => void;
  /** Direct successor titles shown by the parked step card in the session dock. */
  nextNodeTitles?: string[];
  /** Whether a transitive downstream node references this node's handoff. */
  downstreamReferencesHandoff?: boolean;
}

/**
 * Theater act card: instruction + metrics on the stage surface.
 * A dedicated header control opens the companion inspector so nested session
 * interactions never compete with a whole-card click target.
 */
export function RunTheaterActCard({
  data,
  state,
  runId,
  nodeId,
  live,
  artifactCount = 0,
  variant = "stage",
  inspectorOpen = false,
  onToggleInspector,
  emphasized = true,
  interaction,
  conversation = [],
  conversationEnabled = true,
  conversationOpen: conversationOpenProp,
  onConversationOpenChange,
  onNodeCompleted,
  showCompletedOutput = false,
  nextNodeTitles = [],
  downstreamReferencesHandoff = false,
}: RunTheaterActCardProps) {
  const { i18n, t } = useTranslation();
  const locale =
    i18n.resolvedLanguage === "en-US" ? ("en-US" as const) : ("zh-CN" as const);
  const agentCatalog = useAgentCatalog();
  const kindLabel = createMockWorkflowNodeType(data.kind, locale).label;
  const tone = runStatusTone(state.status);
  const detail = resolveTheaterActDetail(
    data,
    agentCatalog,
    isAwaitingExecutor(state) ? null : state.effectiveExecutor,
  );
  const detailKind = resolveTheaterActDetailKind(data);
  const instruction = resolveTheaterActInstruction(data);
  const compact = variant === "compact";
  const [uncontrolledConversationOpen, setUncontrolledConversationOpen] =
    useState(false);
  const conversationOpen = conversationOpenProp ?? uncontrolledConversationOpen;
  const setConversationOpen =
    onConversationOpenChange ?? setUncontrolledConversationOpen;
  const conversationMessageCount = useMemo(
    () =>
      conversation.reduce(
        (count, item) => (item.kind === "message" ? count + 1 : count),
        0,
      ),
    [conversation],
  );
  // Keep the session dock available during HITL so readers can inspect prior
  // node messages before answering a permission or clarify gate.
  // Only Agent nodes own sessions. Giving control nodes a dock produces a misleading
  // session placeholder because those nodes can never receive a session id.
  const canUseConversation =
    data.kind === "agent" && !compact && conversationEnabled;
  const isConversationOpen = conversationOpen && canUseConversation;
  const sessionChatIdentity =
    isConversationOpen && state.sessionId != null
      ? { sessionId: state.sessionId }
      : null;
  const interactive = data.agentConfig?.interactive === true;
  const completion = state.completion;
  const awaitingConfirmation = completion?.needsConfirmation === true;
  // A provisional snapshot and an unconfirmed opening turn both belong to the user's
  // participation, so neither may read as paused even when the backend classified the park.
  const participation =
    completion?.provisional === true || awaitingConfirmation;
  // The backend classifies a new park (`awaiting_user` / `abnormal`) where it writes the snapshot,
  // because only the park site knows the turn origin and stop cause. Snapshots written before the
  // field existed keep the paused heuristic: unchanged surface, never a guessed classification.
  const parkBadgeKey =
    interactive && state.status === "awaiting_input" && !participation
      ? completion?.parkKind === "abnormal"
        ? abnormalParkBadge(completion)
        : completion?.parkKind === "awaiting_user"
          ? undefined
          : completion?.ready !== true
            ? "workflowRun.stepCard.pausedBadge"
            : undefined
      : undefined;
  const sessionInteraction =
    sessionChatIdentity !== null &&
    interactive &&
    runId !== undefined &&
    nodeId !== undefined &&
    state.nodeRunId !== undefined
      ? {
          runId,
          nodeId,
          nodeRunId: state.nodeRunId,
          ...(state.completion !== undefined
            ? { completion: state.completion }
            : {}),
          nextNodeTitles,
          ...(downstreamReferencesHandoff &&
          state.handoff?.status !== "submitted"
            ? { handoffPending: true }
            : {}),
          ...(state.taskVerdict !== undefined
            ? { taskVerdict: state.taskVerdict }
            : {}),
          ...(data.agentConfig?.completion?.checklist === true
            ? { checklistEnabled: true }
            : {}),
          ...(state.checklist !== undefined
            ? { checklist: state.checklist }
            : {}),
        }
      : undefined;
  const hasHitl = interaction !== undefined;
  const retryWait =
    state.status === "retry_waiting" ? state.retryWait : undefined;
  // A waiting retry has not started, so its countdown replaces the time range.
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

  const metrics = (
    <div className="space-y-2.5">
      {retryWait !== undefined && (
        <p className="text-[11px] font-medium tabular-nums text-orange-700 dark:text-orange-300">
          <RunRetryWaitLabel wait={retryWait} />
        </p>
      )}
      {timingRange !== null && (
        <p className="text-[10px] tabular-nums text-muted-foreground/65">
          {timingRange}
        </p>
      )}
    </div>
  );

  // Stage facts name every run detail the card reports, so a glance answers what ran this
  // node, when, and how long it took without opening the inspector.
  const durationLabel =
    state.status === "retry_waiting" ||
    state.startedAt === undefined ||
    state.finishedAt === undefined
      ? null
      : formatElapsedDuration(
          new Date(state.finishedAt).getTime() -
            new Date(state.startedAt).getTime(),
        );
  const detailLabel =
    detailKind === "tool"
      ? t("workflowRun.theater.tool")
      : detailKind === "condition"
        ? t("workflowRun.theater.condition")
        : detailKind === "executor"
          ? t("workflowRun.theater.executor")
          : undefined;
  const hasFacts =
    retryWait !== undefined ||
    (detail !== undefined && detailLabel !== undefined) ||
    timingRange !== null ||
    durationLabel !== null;
  const stageFacts = hasFacts ? (
    <dl className="flex flex-wrap items-center gap-x-5 gap-y-2 border-t border-border/60 pt-3 text-xs">
      {retryWait !== undefined && (
        <div className="min-w-0">
          <p className="text-[11.5px] font-medium tabular-nums text-orange-700 dark:text-orange-300">
            <RunRetryWaitLabel wait={retryWait} />
          </p>
        </div>
      )}
      {detail !== undefined && detailLabel !== undefined && (
        <div className="flex min-w-0 items-center gap-2">
          <dt className="shrink-0 text-muted-foreground">{detailLabel}</dt>
          <dd className="min-w-0 truncate rounded-[var(--wf-radius-chip)] bg-[var(--wf-surface-inset)] px-1.5 py-0.5 font-mono text-[11px] text-foreground/90">
            {detail}
          </dd>
        </div>
      )}
      {timingRange !== null && (
        <div className="flex items-center gap-2">
          <dt className="shrink-0 text-muted-foreground">
            {t("workflowRun.theater.timing")}
          </dt>
          <dd className="tabular-nums text-foreground/90">{timingRange}</dd>
        </div>
      )}
      {durationLabel !== null && (
        <div className="flex items-center gap-2">
          <dt className="shrink-0 text-muted-foreground">
            {t("workflowRun.theater.duration")}
          </dt>
          <dd className="font-medium tabular-nums text-foreground/90">
            {durationLabel}
          </dd>
        </div>
      )}
    </dl>
  ) : null;
  // Condition and Output nodes carry their own body; only the remaining kinds own an
  // instruction, and only those report committed output on the stage. An empty instruction
  // leaves no section behind, so a node without one never shows an empty panel.
  const showsInstruction =
    !compact &&
    data.kind !== "condition" &&
    data.kind !== "output" &&
    instruction.trim() !== "";
  // Only a succeeded node has committed output; a running draft stays out of the copyable
  // output section so it cannot be mistaken for the finished result.
  const outputSummary =
    state.status === "succeeded" ? state.output?.summary : undefined;
  const showsOutput =
    !compact &&
    data.kind !== "condition" &&
    data.kind !== "output" &&
    (outputSummary !== undefined || showCompletedOutput);
  function renderSessionDock(
    dockTone: ActSessionDockTone,
    dockCompact = false,
  ): ReactNode {
    if (!canUseConversation) {
      return null;
    }
    return (
      <RunActSessionDock
        open={isConversationOpen}
        messageCount={conversationMessageCount}
        onOpenChange={setConversationOpen}
        tone={dockTone}
        compact={dockCompact}
      />
    );
  }

  const stageDock = renderSessionDock("stage", false);
  const compactStageDock = renderSessionDock("stage", true);
  const hitlDock = renderSessionDock("hitl", true);

  const hitlPanel = (() => {
    if (!hasHitl) {
      return undefined;
    }
    const accessory = hitlDock;
    const body =
      typeof interaction === "function" ? (
        interaction({ accessory })
      ) : (
        <div className="overflow-hidden rounded-xl border border-amber-500/25 bg-amber-500/[0.04]">
          <div className="flex items-center justify-between gap-2 border-b border-amber-500/15 px-2.5 py-1.5">
            <p className="truncate text-[11px] font-medium text-amber-950/75 dark:text-amber-100/75">
              {t("workflowRun.hitl.panelLabel")}
            </p>
            {accessory}
          </div>
          <div className="p-2.5 pt-2">{interaction}</div>
        </div>
      );
    return (
      <div
        className="pt-1"
        onClick={(event) => event.stopPropagation()}
        onKeyDown={(event) => event.stopPropagation()}
        onPointerDown={(event) => event.stopPropagation()}
      >
        {body}
      </div>
    );
  })();

  // A pending gate belongs beside the card title: the instruction below may run for
  // several screens, and its length must never bury the controls that unblock the run.
  // Only the conversation view and compact cards keep the panel in the footer, where
  // they already share space with the session dock.
  const hitlNearHeader =
    hitlPanel !== undefined && !compact && !isConversationOpen;
  const hitlInFooter = hitlPanel !== undefined && !hitlNearHeader;

  // Stage cards host the session pill directly in the header action cluster when no HITL gate
  // owns it, eliminating an otherwise empty full-width footer bar.
  const stageDockInHeader =
    stageDock !== null && !compact && !isConversationOpen && !hasHitl;

  const stageSections = (
    <div className="space-y-3.5">
      {hitlNearHeader ? hitlPanel : null}
      {stageFacts}
      {data.kind === "condition" && (
        <RunConditionStage data={data} state={state} />
      )}
      {data.kind === "output" && (
        <section className={STAGE_SECTION_CLASS}>
          {state.output?.summary !== undefined ? (
            <RunTextBlock
              label={t("workflowRun.inspector.output")}
              labelClassName={STAGE_LABEL_CLASS}
              text={formatWorkflowNodeOutput(state.output.summary)}
              className="mt-1 max-h-80 font-mono text-xs leading-5 text-foreground/90"
            />
          ) : (
            <>
              <p className={STAGE_LABEL_CLASS}>
                {t("workflowRun.inspector.output")}
              </p>
              <p className="mt-1.5 text-[13px] text-muted-foreground">
                {t("workflowRun.theater.outputPending")}
              </p>
            </>
          )}
        </section>
      )}
      {showsInstruction && (
        <section className={STAGE_SECTION_CLASS}>
          <RunMarkdownBlock
            label={t("workflowRun.theater.instruction")}
            labelClassName={STAGE_LABEL_CLASS}
            key={instruction}
            collapsible
            text={instruction}
          />
        </section>
      )}
      {showsOutput && (
        <section className={STAGE_SECTION_CLASS}>
          {outputSummary !== undefined ? (
            isStructuredWorkflowNodeOutput(outputSummary) ? (
              <RunTextBlock
                label={t("workflowRun.inspector.output")}
                labelClassName={STAGE_LABEL_CLASS}
                text={outputSummary}
                className="mt-1 max-h-none overflow-y-visible font-mono text-xs leading-5 text-foreground/90"
              />
            ) : (
              <RunMarkdownBlock
                label={t("workflowRun.inspector.output")}
                labelClassName={STAGE_LABEL_CLASS}
                text={outputSummary}
              />
            )
          ) : (
            <>
              <p className={STAGE_LABEL_CLASS}>
                {t("workflowRun.inspector.output")}
              </p>
              <p className="mt-1.5 text-[13px] text-muted-foreground">
                {t(
                  state.status === "inactive"
                    ? "workflowRun.theater.notRunThisRound"
                    : "workflowRun.loopView.outputPending",
                )}
              </p>
            </>
          )}
        </section>
      )}
      {data.kind !== "condition" && state.errorMessage !== undefined && (
        <section className="rounded-[var(--wf-radius-card)] border border-destructive/30 bg-destructive/5 px-4 py-3">
          <p className={STAGE_LABEL_CLASS}>{t("workflowRun.text.error")}</p>
          <RunSelectableText className="mt-1 whitespace-pre-wrap break-words text-sm text-destructive">
            {state.errorMessage}
          </RunSelectableText>
        </section>
      )}
    </div>
  );

  const hasStageDetails =
    hitlNearHeader ||
    stageFacts !== null ||
    data.kind === "condition" ||
    data.kind === "output" ||
    showsInstruction ||
    showsOutput ||
    state.errorMessage !== undefined;

  return (
    <WorkflowNodeCardShell
      kind={data.kind}
      title={data.title}
      description={data.description}
      kindLabel={kindLabel}
      density={compact ? "compact" : "stage"}
      titleAccessory={
        data.kind === "agent" ? (
          <AgentExecutionModeMark
            interactive={data.agentConfig?.interactive === true}
          />
        ) : undefined
      }
      className={cn(
        compact
          ? "w-full"
          : isConversationOpen
            ? "flex h-full min-h-0 w-full max-w-none flex-col overflow-hidden"
            : "mx-auto w-full",
        "transition-[border-color,box-shadow] duration-200 ease-out motion-reduce:transition-none",
        emphasized &&
          live &&
          state.status === "running" &&
          "theater-live-breathe",
        emphasized &&
          live &&
          state.status === "awaiting_input" &&
          "theater-live-breathe-amber",
      )}
      ariaLabel={`${data.title}: ${t(tone.labelKey)}`}
      aria-live={compact ? undefined : "polite"}
      frameClassName={cn(
        tone.ring,
        "ring-1 transition-[box-shadow,ring-color] duration-300",
        live && state.status === "running" && "ring-sky-500/35",
        live && state.status === "awaiting_input" && "ring-amber-500/35",
      )}
      detailsClassName={
        isConversationOpen
          ? "min-h-0 flex-1 overflow-hidden p-0"
          : compact
            ? undefined
            : "px-5 pt-2 pb-5"
      }
      headerAccessory={
        <div className="flex items-center gap-1.5">
          {artifactCount > 0 && (
            <Badge variant="secondary" className="tabular-nums text-[10.5px]">
              {t("workflowRun.artifacts.countBadge", { count: artifactCount })}
            </Badge>
          )}
          <RunStatusBadge
            status={state.status}
            live={emphasized && isNodeWorking(state.status)}
            className={
              completion?.parkKind === "abnormal" && parkBadgeKey !== undefined
                ? "border-destructive/35 bg-destructive/10 text-destructive"
                : undefined
            }
            {...(parkBadgeKey !== undefined ? { labelKey: parkBadgeKey } : {})}
          />
          {state.stopReason === "loop_exit" && (
            <span className="text-[11px] text-muted-foreground">
              {t("workflowRun.loopExit.completed")}
            </span>
          )}
          {state.stopReason === "loop_max_iterations" && (
            <span className="text-[11px] text-muted-foreground">
              {t("workflowRun.loopView.maxIterations")}
            </span>
          )}
        </div>
      }
      headerEnd={
        stageDockInHeader || onToggleInspector !== undefined ? (
          <div className="flex shrink-0 items-center gap-1.5">
            {stageDockInHeader ? stageDock : null}
            {onToggleInspector !== undefined ? (
              <RunInspectorToggle
                open={inspectorOpen}
                onToggle={onToggleInspector}
              />
            ) : null}
          </div>
        ) : undefined
      }
      body={
        isConversationOpen ? (
          <p className="mt-0.5 text-[11.5px] text-muted-foreground">
            {t("workflowRun.conversation.sessionMode")}
          </p>
        ) : compact ? (
          data.description.trim() !== "" ? (
            <p className="mt-1 line-clamp-2 text-[11.5px] leading-4 text-muted-foreground">
              {data.description}
            </p>
          ) : null
        ) : data.description.trim() !== "" ? (
          <RunSelectableText className="mt-1.5 w-fit max-w-full text-[13px] leading-5 text-muted-foreground">
            {data.description}
          </RunSelectableText>
        ) : null
      }
      details={
        isConversationOpen ? (
          <div
            className="flex h-full min-h-0 flex-col px-3 pb-2 pt-1 animate-in fade-in slide-in-from-bottom-1 duration-200 motion-reduce:animate-none"
            onClick={(event) => event.stopPropagation()}
            onKeyDown={(event) => event.stopPropagation()}
          >
            {sessionChatIdentity !== null ? (
              <RunNodeSessionChat
                key={state.nodeRunId ?? state.sessionId}
                sessionId={sessionChatIdentity.sessionId}
                status={state.status}
                interaction={sessionInteraction}
                onNodeCompleted={onNodeCompleted}
                sessionActions={
                  sessionInteraction !== undefined || hitlPanel === undefined
                    ? compactStageDock
                    : undefined
                }
              />
            ) : (
              <div className="flex min-h-0 flex-1 items-center justify-center px-4 text-center text-sm text-muted-foreground">
                {t(
                  state.status === "retry_waiting"
                    ? "workflowRun.retryWait.sessionPending"
                    : isNodeWorking(state.status)
                      ? "workflowRun.conversation.waiting"
                      : "workflowRun.conversation.idle",
                )}
              </div>
            )}
          </div>
        ) : compact || !hasStageDetails ? undefined : (
          stageSections
        )
      }
      footer={
        sessionInteraction !== undefined ? undefined : hitlInFooter ? (
          hitlPanel
        ) : hitlNearHeader ? undefined : sessionChatIdentity !==
          null ? undefined : isConversationOpen ? (
          <div className="flex items-center justify-end">{stageDock}</div>
        ) : compact ? (
          <div className="flex items-end gap-3">
            <div className="min-w-0 flex-1">{metrics}</div>
            {compactStageDock}
          </div>
        ) : undefined
      }
    />
  );
}

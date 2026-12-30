import type * as acp from "@agentclientprotocol/sdk";
import { LocalTransportError, RemoteContractError } from "@ora/contracts";
import type { SkillPicks } from "@ora/editor/composer";
import { IconCheck } from "@tabler/icons-react";
import {
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import { useStore } from "zustand";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@ora/ui";
import type {
  GraphWorkflowNodeStatus,
  WorkflowNodeCompletion,
  WorkflowNodeCompletionBlocker,
  WorkflowNodeCompletionBlockerKind,
  WorkflowNodeDeliverableChecklist,
  WorkflowNodeStopCause,
  GraphWorkflowNodeState,
} from "@ora/workflow-runtime";
import type { WorkflowNodeIncompleteParams } from "@ora/contracts";
import { useChatStore } from "../../chat-store-context";
import { useContractsClient } from "../../contracts-client-context";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import {
  useCompleteWorkflowNode,
  useConfirmWorkflowNodeChecklist,
} from "../../state/data/workflow-runs";
import { useAgents } from "../../state/hooks/use-agents";
import { RunChatWorkspace } from "./run-chat-workspace";
import { ChatView } from "../chat/chat-view";
import { expandPromptRoleTokens } from "../chat/expand-prompt-role-tokens";
import { isSelectedSkillRefusal } from "../chat/selected-skill-refusal";
import {
  abnormalParkBadge,
  isAwaitingConfirmation,
} from "./run-node-completion";
import {
  RunNodeStepBar,
  type StepBarAction,
  type StepBarNote,
  type StepBarNoteGroup,
} from "./run-node-step-bar";
import { RunNodeDeliverableChecklist } from "./run-node-deliverable-checklist";

const RUNNING_SESSION_RELOAD_DELAY_MS = 250;
const STREAM_OVERFLOW_MAX_AUTO_RETRIES = 2;
const STREAM_OVERFLOW_RETRY_BASE_MS = 250;
const NODE_SESSION_CONVERSATION_NAVIGATION = {
  placement: "container",
  minAnchors: 2,
} as const;

/** Conservative preview for node runs that predate `payload.completion`; never ready. */
const UNKNOWN_COMPLETION: WorkflowNodeCompletion = {
  blockers: [{ kind: "turn_unknown", params: {} }],
  warnings: [],
  provisional: false,
  ready: false,
  needsConfirmation: false,
};

/** Everything the step card needs from the owning workflow act. */
interface RunNodeSessionInteraction {
  nodeRunId: string;
  runId: string;
  nodeId: string;
  /** Persisted completion preview of the parked turn; absent on older node runs. */
  completion?: WorkflowNodeCompletion;
  taskVerdict?: GraphWorkflowNodeState["taskVerdict"];
  /** Direct successor titles; empty means this is the last step. */
  nextNodeTitles?: string[];
  /** Downstream graph references this node's handoff while it is not yet submitted. */
  handoffPending?: boolean;
  /** The frozen node opts into the runtime deliverable checklist (`completion.checklist: true`). */
  checklistEnabled?: boolean;
  /** Projected runtime checklist; absent means the payload carries no checklist key. */
  checklist?: WorkflowNodeDeliverableChecklist;
}

interface RunNodeSessionChatProps {
  /** The real Ora session bound to this node. */
  sessionId: string;
  status: GraphWorkflowNodeStatus;
  /** Interactive nodes need these identifiers to expose their explicit completion action. */
  interaction?: RunNodeSessionInteraction;
  /** Actions placed at the right edge of the transcript's trailing slot. */
  sessionActions?: ReactNode;
  /** Reports a confirmed interactive completion so the workspace can follow the next node. */
  onNodeCompleted?: (nodeId: string) => void;
}

/**
 * Renders every workflow-node session through the ordinary chat store and `ChatView`.
 *
 * Ora supplies the first prompt for both node kinds. Interactive nodes additionally expose the
 * ordinary composer and completion control; non-interactive nodes remain transcript-only.
 */
export function RunNodeSessionChat({
  sessionId,
  status,
  interaction,
  sessionActions,
  onNodeCompleted,
}: RunNodeSessionChatProps) {
  const { t } = useTranslation();
  const workspace = useContext(RunChatWorkspace);
  const chatStore = useChatStore();
  const client = useContractsClient();
  const agentsQuery = useAgents();
  // Fetches one role's persona content for prompt expansion; a miss is ordinary.
  const resolveAgentContent = async (agentId: string) => {
    try {
      return (await client.agent.get({ agentId })).agent;
    } catch {
      return undefined;
    }
  };
  const conversation = useStore(
    chatStore,
    (state) => state.conversations[sessionId],
  );
  const complete = useCompleteWorkflowNode();
  const confirmChecklist = useConfirmWorkflowNodeChecklist();
  const showContractError = useContractErrorToast();
  const interactive = interaction !== undefined;
  /** Force completion stays behind an explicit confirmation because it can advance half a turn. */
  const [forceOpen, setForceOpen] = useState(false);
  /**
   * Blockers from the latest rejected completion, tagged with the turn they describe. File checks
   * run only when completion is clicked, so these cannot live in the park snapshot; showing them
   * here reuses the same blocker reasons the card already renders while keeping a ready snapshot.
   * Tagging the turn lets a later poll clear the rejection by derivation instead of an effect.
   */
  const [rejection, setRejection] = useState<{
    identity: string;
    blockers: WorkflowNodeCompletionBlocker[];
  }>({ identity: "", blockers: [] });
  const completion = interaction?.completion ?? UNKNOWN_COMPLETION;
  // The frozen node's checklist opt-in decides whether any checklist branch or block applies;
  // legacy nodes never read the new payload key and keep their existing card behavior.
  const checklistEnabled = interaction?.checklistEnabled === true;
  const checklist = interaction?.checklist;
  const checklistStatus = checklistEnabled
    ? (checklist?.status ?? "missing")
    : undefined;
  const checklistCurrent = checklist?.current;
  // A node parked before completion snapshots existed has no preview to gate on. It keeps the
  // ordinary completion entry: the backend materializes the snapshot from the session history and
  // applies the same blockers gate, returning `workflow_node_incomplete` when the turn is not
  // finished. Guessing readiness here would either block a valid completion or hide the check.
  const hasCompletionSnapshot = interaction?.completion !== undefined;
  const completionReady = hasCompletionSnapshot && completion.ready === true;
  // A provisional snapshot is the park path's guess before the turn settled. Its blockers are not
  // final: `prepare` re-derives the same turn and repairs the snapshot when it can, so the card
  // keeps offering completion, but it never enables the right-bottom advancement action.
  const completionProvisional =
    hasCompletionSnapshot && completion.provisional === true;
  // The workflow's opening turn always parks unconfirmed, so the node waits for the user instead
  // of offering to advance: the agent may have ended that reply with a question. The backend
  // classifies this gate; only `confirmInitialTurn` lifts it and `force` cannot stand in for it.
  const completionNeedsConfirmation = isAwaitingConfirmation(
    interaction?.completion,
  );
  // An agent-policy turn whose accepted signal waits for the user's approval, or one that has not
  // signaled yet. The backend materializes both gates into blockers and the card reads those.
  const completionAgentConfirmation =
    interaction?.completion?.requiresAgentConfirmation === true;
  const completionAwaitingAgentSignal =
    interaction?.completion?.awaitsAgentSignal === true;
  // The opening turn's own confirmation, read from the materialized blockers rather than from the
  // single-blocker shortcut: an agent-policy first turn also carries the signal blocker.
  const openingTurnUnconfirmed = completion.blockers.some(
    (blocker) => blocker.kind === "turn_unconfirmed",
  );
  const completionParkKind = hasCompletionSnapshot
    ? completion.parkKind
    : undefined;
  // A user stop stays "awaiting input": the user chose to stop, so it is not a system failure.
  // The backend parks an accepted-but-unconfirmed agent signal as `awaiting_user` too; that turn
  // ended normally, so it must not read as the user's stop.
  const completionUserStopped =
    hasCompletionSnapshot &&
    !completionProvisional &&
    !completionNeedsConfirmation &&
    !completionAwaitingAgentSignal &&
    !completionAgentConfirmation &&
    completionParkKind === "awaiting_user";
  // Timeout, truncation, refusal, unknown end, session crash, or an output-contract failure.
  const completionAbnormal =
    hasCompletionSnapshot &&
    !completionProvisional &&
    !completionNeedsConfirmation &&
    completionParkKind === "abnormal";
  // Snapshots written before `parkKind` existed keep the existing paused presentation.
  const completionLegacy =
    hasCompletionSnapshot &&
    !completionReady &&
    !completionProvisional &&
    !completionNeedsConfirmation &&
    completionParkKind === undefined;
  // A new turn, another node, a new checklist revision or a different checklist confirmation
  // state makes the previous rejection stale; keep it while the same turn, revision and
  // confirmation state is polled again so the card still explains why the last click was
  // refused. Fixing files in the workspace does not change this identity.
  const checklistIdentity = checklistEnabled
    ? `:${checklistCurrent?.revision ?? ""}:${checklistCurrent?.digest ?? ""}:${checklistStatus ?? ""}`
    : "";
  const completionTurnIdentity = `${interaction?.nodeRunId ?? ""}:${completion.turnKey?.userSeq ?? ""}:${completion.turnKey?.endedSeq ?? ""}${checklistIdentity}`;
  const rejectionBlockers =
    rejection.identity === completionTurnIdentity ? rejection.blockers : [];
  const checklistRejectionBlockers = checklistEnabled
    ? rejectionBlockers.filter(
        (blocker) =>
          blocker.kind === "checklist_item_missing" ||
          blocker.kind === "checklist_item_unchanged",
      )
    : [];
  const taskVerdictBlocker = [
    ...completion.blockers,
    ...rejectionBlockers,
  ].find((blocker) =>
    [
      "task_verdict_failed",
      "task_verdict_missing",
      "task_verdict_expired",
    ].includes(blocker.kind),
  );
  // Keep the verdict visible first, alongside the independent gates that force would bypass.
  const otherVerdictBlockers = taskVerdictBlocker
    ? [...completion.blockers, ...rejectionBlockers].filter(
        (blocker, index, blockers) =>
          ![
            "turn_unconfirmed",
            "agent_confirmation_pending",
            "agent_signal_pending",
            "task_verdict_failed",
            "task_verdict_missing",
            "task_verdict_expired",
          ].includes(blocker.kind) &&
          blockers.findIndex(
            (other) =>
              other.kind === blocker.kind &&
              other.params?.path === blocker.params?.path,
          ) === index,
      )
    : [];
  const verdictForceLosesStructuredOutput = otherVerdictBlockers.some(
    (blocker) => blocker.kind === "structured_invalid",
  );
  const otherRejectionBlockers = rejectionBlockers.filter(
    (blocker) =>
      blocker.kind !== taskVerdictBlocker?.kind &&
      !otherVerdictBlockers.some(
        (other) =>
          other.kind === blocker.kind &&
          other.params?.path === blocker.params?.path,
      ),
  );

  const overflowRecoveryRef = useRef<{
    timer: number | null;
    load: object | null;
  } | null>(null);

  useEffect(() => {
    const scope: NonNullable<typeof overflowRecoveryRef.current> = {
      timer: null,
      load: null,
    };
    overflowRecoveryRef.current = scope;
    return () => {
      overflowRecoveryRef.current = null;
      if (scope.timer !== null) window.clearTimeout(scope.timer);
    };
  }, [chatStore, sessionId]);

  const loadWithOverflowRecovery = useCallback(
    (targetSessionId: string) => {
      const scope = overflowRecoveryRef.current;
      if (scope === null) return;
      if (scope.timer !== null) {
        window.clearTimeout(scope.timer);
        scope.timer = null;
      }
      const load = {};
      scope.load = load;
      const attemptLoad = (retries: number) => {
        void chatStore
          .getState()
          .loadSession(targetSessionId)
          .catch((error: unknown) => {
            if (
              overflowRecoveryRef.current !== scope ||
              scope.load !== load ||
              !(error instanceof LocalTransportError) ||
              error.kind !== "stream_queue_overflow" ||
              retries >= STREAM_OVERFLOW_MAX_AUTO_RETRIES
            ) {
              return;
            }
            scope.timer = window.setTimeout(
              () => {
                scope.timer = null;
                const current =
                  chatStore.getState().conversations[targetSessionId];
                if (current?.errorSource === "load") {
                  attemptLoad(retries + 1);
                }
              },
              STREAM_OVERFLOW_RETRY_BASE_MS * 2 ** retries,
            );
          });
      };
      attemptLoad(0);
    },
    [chatStore],
  );

  useEffect(() => {
    const existing = chatStore.getState().conversations[sessionId];
    // Plugin / runtime faults must not retry forever: each load toggles
    // isLoading, remounts the transcript, and jitters Theater. Ordinary chat
    // already stops once `error` is set; keep the same brake here.
    if (existing?.error != null) {
      return;
    }
    // Workflow attachment can seed an empty, "loaded" conversation before its automatic prompt
    // is published. A missing or incomplete conversation loads immediately.
    if (existing === undefined || (!existing.isLoading && !existing.isLoaded)) {
      loadWithOverflowRecovery(sessionId);
      return;
    }
    if (
      status !== "running" ||
      existing.isLoading ||
      existing.isResponding ||
      existing.turns.length > 0
    ) {
      return;
    }
    // The backend binds the Session before preparing its automatic prompt so run cancellation can
    // always find it. If the first replay wins that race, retry only while the node is still
    // running and empty; the first recorded prompt or terminal status ends the loop.
    const retry = window.setTimeout(() => {
      loadWithOverflowRecovery(sessionId);
    }, RUNNING_SESSION_RELOAD_DELAY_MS);
    return () => window.clearTimeout(retry);
  }, [
    chatStore,
    conversation?.error,
    conversation?.isLoaded,
    conversation?.isLoading,
    conversation?.isResponding,
    conversation?.turns.length,
    loadWithOverflowRecovery,
    sessionId,
    status,
  ]);

  const turns = conversation?.turns ?? [];
  const isResponding = conversation?.isResponding ?? false;
  const hasError = (conversation?.error ?? null) !== null;
  const loadFailed = hasError && conversation?.errorSource === "load";
  // The session id is persisted before the workflow-owned first prompt is recorded. Empty replay
  // attempts during that gap must remain one stable loading state; otherwise each retry briefly
  // exposes ChatView's empty-history state and makes the node session appear to flash.
  const isWaitingForFirstTurn =
    status === "running" && turns.length === 0 && !hasError;
  const lastTurn = turns.at(-1);
  const isStreaming = isResponding && (lastTurn?.items.length ?? 0) > 0;
  // Loading a running node follows the workflow-owned first turn. Keep the short
  // load-complete/status-refresh gap disabled through `!isResponding` too; stopping the active
  // turn is session-scoped below and therefore works for both automatic and human prompts.
  const firstTurnInProgress =
    status === "running" &&
    ((conversation?.isLoading ?? true) || !isResponding);
  const active =
    interactive &&
    (status === "awaiting_input" ||
      status === "task_blocked" ||
      status === "running");
  const composerDisabled = !active || firstTurnInProgress;

  const handleSend = async (
    text: string,
    images?: acp.ImageContent[],
    skillPicks?: SkillPicks,
  ) => {
    // The transcript keeps the `@role` chip while the agent reads the role's
    // title, description, and persona content from `agentText`. The user's own
    // message stays first so the recorded prompt retains the tokens and history
    // re-renders the chips after a restart.
    const roleExpansion = await expandPromptRoleTokens(
      text,
      agentsQuery.data ?? [],
      resolveAgentContent,
    );
    const messageText = skillPicks?.agentText ?? text;
    const agentText =
      roleExpansion === null
        ? skillPicks?.agentText
        : `${messageText}\n\n${roleExpansion}`;
    try {
      await chatStore.getState().sendMessage({
        oraSessionId: sessionId,
        text,
        images,
        ...(agentText === undefined ? {} : { agentText }),
        ...(skillPicks === undefined
          ? {}
          : { selectedSkills: skillPicks.skills }),
      });
    } catch (error) {
      // Nothing reached the agent, so the composer must put the message back for the user to
      // pick another Skill; it only does so when the send rejects.
      if (isSelectedSkillRefusal(error)) throw error;
      // The send path already recovers the draft; a rejected promise is surfaced
      // by the chat store, so an unhandled rejection must not escape here.
    }
  };
  const handleStop = () => {
    const turnId = chatStore.getState().conversations[sessionId]?.activeTurnId;
    void client.session
      .cancelPrompt({
        sessionId,
        ...(interaction === undefined
          ? {}
          : { nodeRunId: interaction.nodeRunId }),
        ...(turnId == null ? {} : { turnId }),
      })
      .catch(() => {});
  };

  /**
   * Scoped instruction for a checklist-enabled step whose turn ended normally.
   *
   * Neither the user-stop nor the "did not end normally" copy describes it: only the checklist
   * gate (no declaration, a corrupt one, or a refused live check) keeps the step open, whatever
   * ended the previous turn. The rejected case names the refusal so the agent can fix those paths.
   */
  const checklistContinuePrompt = (): string | undefined => {
    if (!checklistEnabled || completionAbnormal) {
      return undefined;
    }
    if (checklistStatus === "missing" || checklistStatus === "invalid") {
      return t("workflowRun.stepCard.continueChecklistMissingPrompt");
    }
    if (
      checklistStatus === "confirmed" &&
      checklistRejectionBlockers.length > 0
    ) {
      return t("workflowRun.stepCard.continueChecklistRejectedPrompt", {
        reason: otherRejectionBlockers
          .map((blocker) =>
            t(completionBlockerReasonKey(blocker.kind), {
              path:
                typeof blocker.params?.path === "string"
                  ? blocker.params.path
                  : "",
            }),
          )
          .join(t("workflowRun.stepCard.reasonSeparator")),
      });
    }
    return undefined;
  };

  /** Sends one human turn with a scoped instruction; the backend adds the step boundary. */
  const handleContinue = async (ready: boolean) => {
    const checklistPrompt = checklistContinuePrompt();
    let prompt: string;
    if (ready) {
      prompt = t("workflowRun.stepCard.continueReadyPrompt");
    } else if (completionNeedsConfirmation) {
      prompt = t("workflowRun.stepCard.continueUnconfirmedPrompt");
    } else if (checklistPrompt !== undefined) {
      prompt = checklistPrompt;
    } else if (completionUserStopped) {
      prompt = t("workflowRun.stepCard.continueUserStoppedPrompt");
    } else if (completionAbnormal) {
      prompt = t("workflowRun.stepCard.continueAbnormalPrompt", {
        reason: completionParkReasonTexts(completion, t).join(
          t("workflowRun.stepCard.reasonSeparator"),
        ),
      });
    } else if (completionAgentConfirmation) {
      // The agent reported completion and waits for the user's confirmation. The turn ended
      // normally, so neither the stop nor the abnormal copy describes it; the generic blocker
      // text would leak the untranslated `blocker.agent_confirmation_pending` key.
      prompt = t("workflowRun.stepCard.continueAgentReportedPrompt");
    } else if (completionAwaitingAgentSignal) {
      prompt = t("workflowRun.stepCard.continueAwaitingSignalPrompt");
    } else {
      prompt = t("workflowRun.stepCard.continuePrompt", {
        reason: completionBlockerReasonText(completion, t),
      });
    }
    await handleSend(prompt);
  };

  /**
   * Commits completion from the card or the right-bottom action.
   *
   * Force must always be confirmed by the dialog. `confirmInitialTurn` is the ordinary
   * confirmation of the workflow's opening turn: a normal completion that never records the
   * forced audit and therefore never travels with `force`.
   */
  const handleComplete = (force: boolean, confirmInitialTurn = false) => {
    if (interaction === undefined) {
      return;
    }
    complete.mutate(
      {
        runId: interaction.runId,
        nodeId: interaction.nodeId,
        nodeRunId: interaction.nodeRunId,
        force,
        ...(confirmInitialTurn ? { confirmInitialTurn: true } : {}),
      },
      {
        onSuccess: () => {
          setRejection({
            identity: completionTurnIdentity,
            blockers: [],
          });
          onNodeCompleted?.(interaction.nodeId);
        },
        // A rejected completion is a user-visible outcome, not a refresh: a stale turn or a
        // changed output must say so instead of silently leaving the card unchanged. Any other
        // result of this request replaces the previous refusal (ADR D9.2): the card must not keep
        // explaining a rejection that a later completion request has already superseded.
        onError: (error) => {
          if (
            error instanceof RemoteContractError &&
            error.code === "workflow_node_incomplete"
          ) {
            const params = error.payload.params as WorkflowNodeIncompleteParams;
            setRejection({
              identity: completionTurnIdentity,
              blockers: params.blockers.map((blocker) => ({
                kind: blocker.kind,
                params:
                  blocker.params?.path === undefined
                    ? {}
                    : { path: blocker.params.path },
              })),
            });
          } else {
            setRejection({ identity: completionTurnIdentity, blockers: [] });
          }
          showContractError(error);
        },
      },
    );
  };

  /** Confirms the accepted agent signal the user is looking at; stale ids are rejected. */
  const handleCompleteAgent = useCallback(() => {
    if (interaction === undefined) {
      return;
    }
    const signalId = interaction.completion?.agentSignal?.signalId;
    if (signalId === undefined) {
      return;
    }
    // A first-turn signal still needs the opening turn's own explicit confirmation; the backend
    // rejects the signal alone so one click cannot stand in for both gates.
    complete.mutate(
      {
        runId: interaction.runId,
        nodeId: interaction.nodeId,
        nodeRunId: interaction.nodeRunId,
        force: false,
        ...(openingTurnUnconfirmed ? { confirmInitialTurn: true } : {}),
        confirmAgentCompletion: { signalId },
      },
      {
        onSuccess: () => onNodeCompleted?.(interaction.nodeId),
        onError: (error) => {
          if (
            error instanceof RemoteContractError &&
            error.code === "workflow_node_incomplete"
          ) {
            const params = error.payload.params as WorkflowNodeIncompleteParams;
            setRejection({
              identity: completionTurnIdentity,
              blockers: params.blockers.map((blocker) => ({
                kind: blocker.kind,
                params:
                  blocker.params?.path === undefined
                    ? {}
                    : { path: blocker.params.path },
              })),
            });
          } else {
            setRejection({ identity: completionTurnIdentity, blockers: [] });
          }
          showContractError(error);
        },
      },
    );
  }, [
    interaction,
    complete,
    onNodeCompleted,
    showContractError,
    openingTurnUnconfirmed,
    completionTurnIdentity,
  ]);

  /**
   * Confirms the current checklist revision the user is looking at.
   *
   * The request binds the displayed `revision` and `digest`; the backend rejects a stale pair with
   * `workflow_node_checklist_changed`. A successful confirmation changes the checklist identity,
   * which drops any old completion rejection, and clears it explicitly as well.
   */
  const handleConfirmChecklist = () => {
    if (interaction === undefined || checklistCurrent === undefined) {
      return;
    }
    confirmChecklist.mutate(
      {
        runId: interaction.runId,
        nodeId: interaction.nodeId,
        nodeRunId: interaction.nodeRunId,
        revision: checklistCurrent.revision,
        digest: checklistCurrent.digest,
      },
      {
        onSuccess: () => {
          setRejection({ identity: completionTurnIdentity, blockers: [] });
        },
        onError: (error) => {
          showContractError(error);
        },
      },
    );
  };

  /**
   * Retries the ordinary completion after a confirmed checklist refused it on item blockers.
   *
   * It repeats the same normal gates the card would send (opening-turn confirmation and accepted
   * agent signal) without `force`, so fixing the workspace and clicking again can complete.
   */
  const handleRetryConfirmedCompletion = () => {
    const signalId = interaction?.completion?.agentSignal?.signalId;
    if (completionAgentConfirmation && signalId !== undefined) {
      handleCompleteAgent();
      return;
    }
    const confirmInitial =
      openingTurnUnconfirmed ||
      completionNeedsConfirmation ||
      (completionProvisional && completion.turnOrigin === "workflow");
    handleComplete(false, confirmInitial);
  };

  /** Every step action waits while the agent is responding or a completion is in flight. */
  const actionDisabled = isResponding || complete.isPending;
  // The checklist branch handles `missing`/`invalid`/`unconfirmed` with its own primary action
  // everywhere except abnormal stops and task verdicts, whose primary must stay continue/force.
  const checklistPrimaryBranch =
    checklistEnabled &&
    checklistStatus !== undefined &&
    checklistStatus !== "confirmed" &&
    taskVerdictBlocker === undefined &&
    !completionAbnormal;
  const checklistInlineConfirm =
    checklistEnabled &&
    checklistStatus === "unconfirmed" &&
    checklistCurrent !== undefined &&
    !checklistPrimaryBranch;
  const checklistBlock = checklistEnabled ? (
    <RunNodeDeliverableChecklist
      checklist={checklist}
      onConfirm={handleConfirmChecklist}
      confirmBusy={confirmChecklist.isPending}
      confirmDisabled={
        actionDisabled ||
        confirmChecklist.isPending ||
        checklistCurrent === undefined
      }
      showConfirm={checklistInlineConfirm}
    />
  ) : undefined;

  /**
   * The parked step's pending decision, rendered as a slim bar docked inside the composer shell.
   * It states the situation in one line, offers at most two quiet actions plus one solid action,
   * and lists reasons only when something actually blocks completion.
   */
  const stepBar = (() => {
    if (
      !interactive ||
      (status !== "awaiting_input" && status !== "task_blocked")
    ) {
      return undefined;
    }
    const nextNodeTitles = interaction?.nextNodeTitles ?? [];
    const nextNodeLabel = nextNodeTitles.join(
      t("workflowRun.stepCard.nextSeparator"),
    );
    const nextActionLabel =
      nextNodeTitles.length > 0
        ? t("workflowRun.stepCard.readyAction", { next: nextNodeLabel })
        : t("workflowRun.stepCard.readyLastAction");
    const confirmActionLabel =
      nextNodeTitles.length > 0
        ? t("workflowRun.stepCard.confirmInitialAction", {
            next: nextNodeLabel,
          })
        : t("workflowRun.stepCard.confirmInitialLastAction");
    // A provisional workflow-origin snapshot still asks for the explicit confirmation; a
    // provisional human turn keeps the ordinary completion it has always offered.
    const provisionalNeedsConfirmation =
      completionProvisional && completion.turnOrigin === "workflow";
    const checkIcon = <IconCheck className="size-3.5" aria-hidden="true" />;
    const completeAction = (label: string): StepBarAction => ({
      testId: "complete-ready-node",
      label,
      icon: checkIcon,
      busy: complete.isPending,
      disabled: actionDisabled,
      onClick: () => handleComplete(false),
    });
    const confirmInitialAction = (): StepBarAction => ({
      testId: "confirm-initial-turn",
      label: confirmActionLabel,
      icon: checkIcon,
      busy: complete.isPending,
      disabled: actionDisabled,
      onClick: () => handleComplete(false, true),
    });
    const continueAction = (
      label = t("workflowRun.stepCard.continueStep"),
    ): StepBarAction => ({
      testId: "continue-current-step",
      label,
      disabled: actionDisabled,
      onClick: () => void handleContinue(false),
    });
    const forceAction: StepBarAction = {
      testId: "force-complete-node",
      label: t("workflowRun.stepCard.forceAction"),
      disabled: actionDisabled,
      onClick: () => setForceOpen(true),
    };
    const warningNotes: StepBarNote[] = [...new Set(completion.warnings)].map(
      (warning) => ({ text: completionWarningText(warning, t) }),
    );
    const warningGroup: StepBarNoteGroup | undefined =
      warningNotes.length > 0 ? { notes: warningNotes } : undefined;
    // A handoff that downstream nodes already reference stays visible until it is submitted;
    // it explains why the workflow cannot move on even when the turn itself looks finished.
    const handoffGroup: StepBarNoteGroup | undefined =
      interaction?.handoffPending === true
        ? {
            notes: [
              {
                text: t("workflowRun.stepCard.handoffPending"),
                testId: "handoff-pending-warning",
              },
            ],
          }
        : undefined;
    const rejectionGroup: StepBarNoteGroup | undefined =
      otherRejectionBlockers.length > 0
        ? {
            title: t("workflowRun.stepCard.completionRejectedTitle"),
            notes: otherRejectionBlockers.map((blocker) => ({
              text: t(completionBlockerReasonKey(blocker.kind), {
                path:
                  typeof blocker.params?.path === "string"
                    ? blocker.params.path
                    : "",
              }),
            })),
          }
        : undefined;
    /** Keeps only the groups that actually say something, warnings last. */
    const noteGroups = (
      ...groups: (StepBarNoteGroup | undefined)[]
    ): StepBarNoteGroup[] =>
      [...groups, handoffGroup, warningGroup].filter(
        (group): group is StepBarNoteGroup =>
          group !== undefined && group.notes.length > 0,
      );

    if (taskVerdictBlocker) {
      const verdictNotes: StepBarNote[] = [];
      if (interaction?.taskVerdict?.reason) {
        verdictNotes.push({ text: interaction.taskVerdict.reason });
      }
      for (const criterion of interaction?.taskVerdict?.unmetCriteria ?? []) {
        verdictNotes.push({ text: criterion });
      }
      if (interaction?.taskVerdict?.criteria) {
        verdictNotes.push({ text: interaction.taskVerdict.criteria });
      }
      for (const blocker of otherVerdictBlockers) {
        verdictNotes.push({
          text: t(completionBlockerReasonKey(blocker.kind), {
            path: blocker.params?.path ?? "",
          }),
        });
      }
      if (verdictForceLosesStructuredOutput) {
        verdictNotes.push({
          text: t("workflowRun.stepCard.verdictForceStructuredOutputMissing"),
        });
      }
      return (
        <RunNodeStepBar
          tone="danger"
          summary={t(completionBlockerReasonKey(taskVerdictBlocker.kind))}
          details={checklistBlock}
          noteGroups={noteGroups(
            verdictNotes.length > 0 ? { notes: verdictNotes } : undefined,
            rejectionGroup,
          )}
          secondary={[forceAction]}
          primary={continueAction()}
        />
      );
    }
    if (checklistPrimaryBranch) {
      if (checklistStatus === "unconfirmed") {
        return (
          <RunNodeStepBar
            tone="waiting"
            summary={t("workflowRun.stepBar.checklistUnconfirmed")}
            details={checklistBlock}
            noteGroups={noteGroups(rejectionGroup)}
            secondary={[forceAction]}
            primary={{
              testId: "confirm-deliverable-checklist",
              label: t("workflowRun.stepCard.confirmChecklistAction"),
              icon: checkIcon,
              busy: confirmChecklist.isPending,
              disabled:
                actionDisabled ||
                confirmChecklist.isPending ||
                checklistCurrent === undefined,
              onClick: handleConfirmChecklist,
            }}
          />
        );
      }
      return (
        <RunNodeStepBar
          tone={checklistStatus === "invalid" ? "danger" : "waiting"}
          summary={t(
            checklistStatus === "invalid"
              ? "workflowRun.stepBar.checklistInvalid"
              : "workflowRun.stepBar.checklistMissing",
          )}
          details={checklistBlock}
          noteGroups={noteGroups(rejectionGroup)}
          secondary={[forceAction]}
          primary={continueAction()}
        />
      );
    }
    // A confirmed checklist whose completion was refused by item blockers keeps a retry of the
    // ordinary completion beside continue and the documented force exit.
    if (
      checklistEnabled &&
      checklistStatus === "confirmed" &&
      checklistRejectionBlockers.length > 0 &&
      !completionAbnormal
    ) {
      const retryCompleteAction: StepBarAction = {
        testId: "retry-complete-node",
        label: t("workflowRun.stepCard.retryCompleteAction"),
        icon: checkIcon,
        busy: complete.isPending,
        disabled: actionDisabled,
        onClick: handleRetryConfirmedCompletion,
      };
      return (
        <RunNodeStepBar
          tone="danger"
          summary={t("workflowRun.stepBar.checklistRejected")}
          details={checklistBlock}
          noteGroups={noteGroups(rejectionGroup)}
          secondary={[retryCompleteAction, forceAction]}
          primary={continueAction()}
        />
      );
    }
    if (completionReady) {
      return (
        <RunNodeStepBar
          tone="ready"
          summary={t("workflowRun.stepBar.ready")}
          details={checklistBlock}
          noteGroups={noteGroups(rejectionGroup)}
          secondary={[
            {
              testId: "continue-chat",
              label: t("workflowRun.stepCard.continueChat"),
              disabled: actionDisabled,
              onClick: () => void handleContinue(true),
            },
          ]}
          primary={completeAction(nextActionLabel)}
        />
      );
    }
    if (
      completionNeedsConfirmation &&
      !completionAgentConfirmation &&
      !completionAwaitingAgentSignal
    ) {
      return (
        <RunNodeStepBar
          tone="waiting"
          summary={t("workflowRun.stepBar.unconfirmed")}
          details={checklistBlock}
          noteGroups={noteGroups(rejectionGroup)}
          secondary={[continueAction()]}
          primary={confirmInitialAction()}
        />
      );
    }
    if (completionAgentConfirmation) {
      return (
        <RunNodeStepBar
          tone="waiting"
          summary={t("workflowRun.stepBar.agentConfirmation")}
          details={checklistBlock}
          noteGroups={noteGroups(rejectionGroup)}
          secondary={[continueAction()]}
          primary={{
            testId: "confirm-agent-completion",
            label: t("workflowRun.stepCard.confirmAgentAction"),
            icon: checkIcon,
            busy: complete.isPending,
            disabled: actionDisabled,
            onClick: handleCompleteAgent,
          }}
        />
      );
    }
    if (completionAwaitingAgentSignal) {
      return (
        <RunNodeStepBar
          tone="waiting"
          summary={t("workflowRun.stepBar.awaitingAgentSignal")}
          details={checklistBlock}
          noteGroups={noteGroups(rejectionGroup)}
          secondary={[forceAction]}
          primary={continueAction()}
        />
      );
    }
    if (completionProvisional) {
      return (
        <RunNodeStepBar
          tone="waiting"
          summary={t("workflowRun.stepBar.provisional")}
          details={checklistBlock}
          noteGroups={noteGroups(rejectionGroup)}
          secondary={[continueAction(), forceAction]}
          primary={
            provisionalNeedsConfirmation
              ? confirmInitialAction()
              : completeAction(nextActionLabel)
          }
        />
      );
    }
    if (completionUserStopped || completionAbnormal) {
      // The stop causes and contract failures are the message itself: one joined line keeps the
      // bar compact while still naming every reason, and the summary's tooltip carries the rest.
      const abnormalReasons = completionParkReasonTexts(completion, t);
      return (
        <RunNodeStepBar
          tone={completionAbnormal ? "danger" : "waiting"}
          summary={
            completionAbnormal
              ? abnormalReasons.length > 0
                ? abnormalReasons.join(
                    t("workflowRun.stepCard.reasonSeparator"),
                  )
                : t("workflowRun.stepBar.abnormal")
              : t("workflowRun.stepBar.userStopped")
          }
          details={checklistBlock}
          noteGroups={noteGroups(rejectionGroup)}
          secondary={[forceAction]}
          primary={continueAction(
            completionAbnormal &&
              abnormalParkBadge(completion) ===
                "workflowRun.stepCard.failedAttemptBadge"
              ? t("workflowRun.stepCard.retryStep")
              : t("workflowRun.stepCard.continueStep"),
          )}
        />
      );
    }
    if (completionLegacy) {
      return (
        <RunNodeStepBar
          tone="paused"
          summary={t("workflowRun.stepBar.blocked")}
          details={checklistBlock}
          noteGroups={noteGroups(
            {
              notes: [
                ...new Set(completion.blockers.map((blocker) => blocker.kind)),
              ].map((kind) => ({ text: t(completionBlockerReasonKey(kind)) })),
            },
            rejectionGroup,
          )}
          secondary={[forceAction]}
          primary={continueAction()}
        />
      );
    }
    return (
      <RunNodeStepBar
        tone="paused"
        summary={t("workflowRun.stepBar.legacy")}
        details={checklistBlock}
        noteGroups={noteGroups(rejectionGroup)}
        secondary={[continueAction(), forceAction]}
        primary={{
          testId: "complete-legacy-node",
          label: t("workflowRun.stepCard.legacyAction"),
          icon: checkIcon,
          busy: complete.isPending,
          disabled: actionDisabled,
          onClick: () => handleComplete(false),
        }}
      />
    );
  })();

  // Force overrides the checklist gate as a whole. Name every checklist reason the audit will
  // record so the confirmation dialog can state the consequence instead of a generic override.
  const checklistForceReasons: string[] = [];
  if (checklistEnabled) {
    const seen = new Set<string>();
    const addReason = (kind: WorkflowNodeCompletionBlockerKind, path = "") => {
      const key = `${kind}:${path}`;
      if (seen.has(key)) return;
      seen.add(key);
      checklistForceReasons.push(t(completionBlockerReasonKey(kind), { path }));
    };
    if (checklistStatus === "missing" || checklistStatus === "invalid") {
      addReason("checklist_missing");
    }
    if (checklistStatus === "unconfirmed") {
      addReason("checklist_confirmation_pending");
    }
    for (const blocker of checklistRejectionBlockers) {
      addReason(
        blocker.kind,
        typeof blocker.params?.path === "string" ? blocker.params.path : "",
      );
    }
  }
  const showConfirmedChecklistForceConsequence =
    checklistEnabled &&
    checklistStatus === "confirmed" &&
    checklistRejectionBlockers.length === 0;
  // Each reason is a complete sentence. Strip only interior terminal punctuation when joining so
  // the separator does not produce "。；", while preserving the established single-reason copy.
  const checklistForceReasonText =
    checklistForceReasons.length > 1
      ? checklistForceReasons
          .map((reason, index) =>
            index < checklistForceReasons.length - 1
              ? reason.replace(/[。.]+$/u, "")
              : reason,
          )
          .join(t("workflowRun.stepCard.reasonSeparator"))
      : (checklistForceReasons[0] ?? "");

  return (
    <div className="flex h-full min-h-0 flex-1 overflow-hidden rounded-xl border border-border/70 bg-background">
      <ChatView
        taskId={workspace.kind === "task" ? workspace.taskId : undefined}
        projectId={workspace.kind === "none" ? undefined : workspace.projectId}
        workspaceId={
          workspace.kind === "none" ? undefined : workspace.workspaceId
        }
        sessionId={sessionId}
        turns={turns}
        // A damaged replay may start with a human follow-up. Older recordings
        // lack host IDs, so retain the opening-turn fallback for those histories.
        hideInitialUserMessage={
          !turns[0]?.sentLocally &&
          !turns[0]?.userMessage.protocolMessageId?.startsWith(
            "ora:workflow-follow-up:",
          )
        }
        modelChanges={conversation?.modelChanges}
        userName={t("account.unknownIdentity")}
        isResponding={isResponding}
        isStreaming={isStreaming}
        isLoading={
          !hasError &&
          turns.length === 0 &&
          (conversation === undefined ||
            conversation.isLoading ||
            isWaitingForFirstTurn)
        }
        error={conversation?.error ?? null}
        errorHint={
          loadFailed &&
          (status === "awaiting_input" || status === "task_blocked")
            ? t("workflowRun.nodeSession.loadErrorHint")
            : undefined
        }
        onRetry={
          loadFailed ? () => loadWithOverflowRecovery(sessionId) : undefined
        }
        pendingPermissions={conversation?.pendingPermissions ?? []}
        roles={agentsQuery.data ?? []}
        availableCommands={conversation?.availableCommands ?? null}
        conversationNavigation={NODE_SESSION_CONVERSATION_NAVIGATION}
        disabled={composerDisabled}
        modelSelectorDisabled
        modelSelectorSessionId={sessionId}
        discoveryScope="models"
        composerVisible={interactive}
        trailing={stepBar}
        // The parked step's own bar above carries the completion action, so the composer slot
        // keeps only the caller's actions (the session dock toggle) instead of a second,
        // duplicate round completion button.
        composerActions={sessionActions}
        onSend={handleSend}
        onStop={handleStop}
        onRespondToPermission={(permissionRequestId, optionId) => {
          void chatStore
            .getState()
            .respondToPermission(sessionId, permissionRequestId, optionId)
            .catch(() => undefined);
        }}
      />
      {interactive && (
        <AlertDialog open={forceOpen} onOpenChange={setForceOpen}>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {t("workflowRun.stepCard.forceTitle")}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {taskVerdictBlocker
                  ? t(
                      `workflowRun.stepCard.forceDescriptionVerdict.${taskVerdictBlocker.kind}`,
                    )
                  : openingTurnUnconfirmed
                    ? t("workflowRun.stepCard.forceDescriptionUnconfirmed")
                    : completionAgentConfirmation
                      ? t("workflowRun.stepCard.forceDescriptionAgentReported")
                      : completionUserStopped
                        ? t("workflowRun.stepCard.forceDescriptionUserStopped")
                        : t("workflowRun.stepCard.forceDescription")}
                {verdictForceLosesStructuredOutput && (
                  <span className="mt-2 block">
                    {t(
                      "workflowRun.stepCard.verdictForceStructuredOutputMissing",
                    )}
                  </span>
                )}
                {checklistForceReasons.length > 0 && (
                  <span
                    data-testid="force-checklist-consequence"
                    className="mt-2 block"
                  >
                    {t("workflowRun.stepCard.forceDescriptionChecklist", {
                      reasons: checklistForceReasonText,
                    })}
                  </span>
                )}
                {showConfirmedChecklistForceConsequence && (
                  <span
                    data-testid="force-confirmed-checklist-consequence"
                    className="mt-2 block"
                  >
                    {t(
                      "workflowRun.stepCard.forceDescriptionChecklistConfirmed",
                    )}
                  </span>
                )}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel disabled={complete.isPending}>
                {t("common.cancel")}
              </AlertDialogCancel>
              <AlertDialogAction
                data-testid="confirm-force-complete"
                variant="destructive"
                disabled={complete.isPending}
                onClick={() => {
                  setForceOpen(false);
                  // The opening turn's own confirmation remains required even on the force
                  // path; only `turn_unconfirmed` needs it (ADR D5).
                  handleComplete(true, openingTurnUnconfirmed);
                }}
              >
                {t("workflowRun.stepCard.forceConfirm")}
              </AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      )}
    </div>
  );
}

/** Stable translation key for one completion blocker; unknown kinds stay conservatively blocking. */
function completionBlockerReasonKey(
  kind: WorkflowNodeCompletionBlockerKind,
): string {
  switch (kind) {
    case "task_verdict_failed":
      return "workflowRun.taskVerdict.failed";
    case "task_verdict_missing":
      return "workflowRun.taskVerdict.missing";
    case "task_verdict_expired":
      return "workflowRun.taskVerdict.expired";
    default:
      return `workflowRun.stepCard.blocker.${kind}`;
  }
}

/** Maps known non-blocking warning codes; unknown backend details stay visible as data. */
function completionWarningText(
  warning: string,
  translate: (key: string) => string,
): string {
  if (warning === "retry_without_result") {
    return translate("workflowRun.stepCard.warning.retry_without_result");
  }
  if (warning === "empty_output") {
    return translate("workflowRun.stepCard.warning.empty_output");
  }
  if (warning === "history_unavailable") {
    return translate("workflowRun.stepCard.warning.history_unavailable");
  }
  if (warning === "file_check_unavailable") {
    return translate("workflowRun.stepCard.warning.file_check_unavailable");
  }
  if (warning === "turn_not_settled") {
    return translate("workflowRun.stepCard.warning.turn_not_settled");
  }
  if (warning.startsWith("history_integrity_gap")) {
    return translate("workflowRun.stepCard.warning.history_integrity_gap");
  }
  return warning;
}

/** Human-readable blocker list used by the legacy card and its scoped continue instruction. */
function completionBlockerReasonText(
  completion: WorkflowNodeCompletion,
  translate: (key: string) => string,
): string {
  const kinds = [
    ...new Set(completion.blockers.map((blocker) => blocker.kind)),
  ];
  if (kinds.length === 0) {
    return translate("workflowRun.stepCard.blocker.turn_unknown");
  }
  return kinds
    .map((kind) => translate(completionBlockerReasonKey(kind)))
    .join(" ");
}

/** Reason copy for each stop cause written by the backend park/prepare path. */
const STOP_CAUSE_REASON_KEYS: Record<WorkflowNodeStopCause, string> = {
  user_stopped: "workflowRun.stepCard.stopCause.user_stopped",
  prompt_timed_out: "workflowRun.stepCard.stopCause.prompt_timed_out",
  stream_dropped: "workflowRun.stepCard.stopCause.stream_dropped",
  session_crashed: "workflowRun.stepCard.stopCause.session_crashed",
  unknown: "workflowRun.stepCard.stopCause.unknown",
};

/** Reason copy for every blocker that can keep a parked turn from completing. */
const ABNORMAL_BLOCKER_REASON_KEYS: Record<
  WorkflowNodeCompletionBlockerKind,
  string
> = {
  turn_stopped: "workflowRun.stepCard.abnormalReason.turn_stopped",
  turn_truncated: "workflowRun.stepCard.abnormalReason.turn_truncated",
  turn_refused: "workflowRun.stepCard.abnormalReason.turn_refused",
  turn_unknown: "workflowRun.stepCard.abnormalReason.turn_unknown",
  turn_unconfirmed: "workflowRun.stepCard.abnormalReason.turn_unconfirmed",
  agent_signal_pending:
    "workflowRun.stepCard.abnormalReason.agent_signal_pending",
  agent_confirmation_pending:
    "workflowRun.stepCard.abnormalReason.agent_confirmation_pending",
  task_verdict_failed: "workflowRun.taskVerdict.failed",
  task_verdict_missing: "workflowRun.taskVerdict.missing",
  task_verdict_expired: "workflowRun.taskVerdict.expired",
  structured_invalid: "workflowRun.stepCard.abnormalReason.structured_invalid",
  output_missing: "workflowRun.stepCard.abnormalReason.output_missing",
  file_missing: "workflowRun.stepCard.abnormalReason.file_missing",
  file_unchanged: "workflowRun.stepCard.abnormalReason.file_unchanged",
  checklist_missing: "workflowRun.stepCard.abnormalReason.checklist_missing",
  checklist_confirmation_pending:
    "workflowRun.stepCard.abnormalReason.checklist_confirmation_pending",
  checklist_item_missing:
    "workflowRun.stepCard.abnormalReason.checklist_item_missing",
  checklist_item_unchanged:
    "workflowRun.stepCard.abnormalReason.checklist_item_unchanged",
};

/**
 * Translation keys naming why a classified park stopped, in display order.
 *
 * The stop cause is authoritative when present, so a blocker that only repeats the stop itself is
 * skipped then; output-contract failures and a mixed-in `turn_unconfirmed` still add their own
 * line. A legacy `awaiting_user` snapshot without a cause is the user's own stop, never a system
 * failure.
 */
function completionParkReasonKeys(
  completion: WorkflowNodeCompletion,
): string[] {
  const hasStopReason =
    completion.stopCause != null || completion.parkKind === "awaiting_user";
  const keys: string[] = [];
  if (completion.stopCause != null) {
    keys.push(STOP_CAUSE_REASON_KEYS[completion.stopCause]);
  } else if (completion.parkKind === "awaiting_user") {
    keys.push(STOP_CAUSE_REASON_KEYS.user_stopped);
  }
  for (const blocker of completion.blockers) {
    if (
      hasStopReason &&
      (blocker.kind === "turn_stopped" ||
        blocker.kind === "turn_truncated" ||
        blocker.kind === "turn_unknown")
    ) {
      continue;
    }
    keys.push(ABNORMAL_BLOCKER_REASON_KEYS[blocker.kind]);
  }
  return [...new Set(keys)];
}

/** Localized stop/contract reasons; equal copy collapses into one line. */
function completionParkReasonTexts(
  completion: WorkflowNodeCompletion,
  translate: (key: string) => string,
): string[] {
  return [
    ...new Set(
      completionParkReasonKeys(completion).map((key) => translate(key)),
    ),
  ];
}

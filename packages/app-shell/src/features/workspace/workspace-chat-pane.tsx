import { useQueryClient } from "@tanstack/react-query";
import { managedChatKey } from "../../state/hooks/use-managed-chats";
import type {
  Workspace,
  AgentRuntimeStatus,
  ListManagedResponse,
} from "@ora/contracts";
import { workspaceKeys } from "../../state/data/workspace";
import { agentRuntimeKeys } from "../../state/data/agent-runtime";
import { missingWorkspaceDirectory } from "../../state/hooks/use-missing-workspace-directory";
import { sessionKeys } from "../../state/data/sessions";
import {
  pendingModelKey,
  usePendingAgentStore,
} from "../../state/stores/pending-agent-store";
import { VersionContext } from "../chat/version-context";
import type * as acp from "@agentclientprotocol/sdk";
import type { ChatTurn, SendMessageRequest } from "@ora/chat";
import type {
  Agent,
  RemoteInstructionsProblem,
  RemoteOperation,
  BranchSessionWarning,
  Session,
  SessionHistoryNotice,
  Skill,
} from "@ora/contracts";
import type { SkillPicks } from "@ora/editor/composer";
import { useContext, useEffect, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { useStore } from "zustand";
import { useChatStore } from "../../chat-store-context";
import type { AgentReadiness } from "../../state/hooks/use-target-agent-readiness";
import type { RemoteWorkspace } from "../../state/hooks/use-remote-workspace";
import {
  useFilesAfterRemoteWork,
  useRemoteOperations,
} from "../../state/hooks/use-remote-operations";
import { useServerSkillExclusions } from "../../state/hooks/use-skills";
import { useSteering } from "./use-steering";
import { ChatView } from "../chat/chat-view";
import { BranchBar } from "../chat/branch-bar";
import { inheritedTurnCount } from "../chat/branch-helpers";
import { SessionBranchNotice } from "../chat/session-branch-notice";
import { ComposerContextBar } from "../chat/composer-context-bar";
import { SessionHistoryBanner } from "../chat/session-history-banner";
import type { SessionSetupPresentation } from "../chat/session-setup";
import {
  SessionUsageIndicator,
  shouldShowSessionUsage,
} from "../chat/session-usage-surface";
import { withLatestOperations } from "../chat/latest-operations";
import { withLatestSkills } from "../chat/latest-skills";
import { useDiscoveredCommands } from "../chat/use-discovered-commands";
import { OperationsUnconfirmed } from "../chat/operation-notes";
import { BackgroundTasksContext, isUnconfirmed } from "./background-tasks";
import { BackgroundTasksButton } from "./background-tasks-button";
import { UnknownOutcomes } from "../chat/unknown-outcomes";
import {
  RemoteProblemNotice,
  RemoteResultsNotice,
} from "./remote-results-notice";

const NO_HISTORY_NOTICES: SessionHistoryNotice[] = [];
const NO_SETUPS: SessionSetupPresentation[] = [];
const NO_TURNS: ChatTurn[] = [];
const NO_OPERATIONS: RemoteOperation[] = [];

/**
 * Usage arrives on the same conversation object as each streamed token.
 * Reading it here keeps that telemetry off the workspace shell.
 */
export function SessionUsageSlot({ sessionId }: { sessionId: string | null }) {
  const chatStore = useChatStore();
  const usage = useStore(chatStore, (state) =>
    sessionId === null ? undefined : state.conversations[sessionId]?.usage,
  );
  if (usage === undefined || !shouldShowSessionUsage(usage)) return null;
  return <SessionUsageIndicator usage={usage} />;
}

/**
 * History notices change when a replay reports a gap, not when a token arrives.
 * A missing conversation must return one stable empty list: a fresh `[]` on
 * every store update would redraw this banner for each token.
 */
export function SessionHistoryNotices({
  session,
}: {
  session: Session | undefined;
}) {
  const chatStore = useChatStore();
  const sessionId = session?.id ?? null;
  const notices = useStore(chatStore, (state) => {
    if (sessionId === null) return NO_HISTORY_NOTICES;
    return state.conversations[sessionId]?.historyNotices ?? NO_HISTORY_NOTICES;
  });
  return <SessionHistoryBanner session={session} notices={notices} />;
}

interface WorkspaceChatPaneProps {
  sessionId: string | null;
  session: Session | undefined;
  taskId?: string;
  projectId?: string;
  workspaceId?: string;
  userName: string;
  pendingTurn: ChatTurn | null;
  pendingSetup: SessionSetupPresentation | null;
  sessionSetups: SessionSetupPresentation[];
  skills: Skill[];
  roles: Agent[];
  targetAgentCli: string | null;
  intentModel?: string;
  prepareQueue?: () => SendMessageRequest["prepare"];
  managed?: boolean;
  managedIdentity?: string | null | undefined;
  managedPermissions?: import("@ora/contracts").SessionPermissionRequest[];
  projectSelected: boolean;
  managedDraft?: boolean;
  sendBlock?: string;
  /** Resolved folder path when the workspace checkout is gone; null when present or unknown. */
  missingDirectory: string | null;
  /** The server the project is on; null for a project on this computer. */
  remote: RemoteWorkspace | null;
  targetAgentReadiness: AgentReadiness;
  showContextBar: boolean;
  onSend: (
    text: string,
    images?: acp.ImageContent[],
    skillPicks?: SkillPicks,
    files?: { summary: string; payload: string; userImageCount?: number },
  ) => void;
  onStop: () => void;
  onRespondToPermission: (
    permissionRequestId: string,
    optionId: string,
  ) => void;
  /** All visible sessions, used for parent/sibling branch navigation. */
  sessions?: readonly Session[];
  onSelectSession?: (sessionId: string) => void;
  pendingEdits?: number;
  onCheckEdits?: () => void;
  branchWarnings?: readonly BranchSessionWarning[];
  onDismissBranchWarnings?: () => void;
  editingTurnId?: string | null;
  editingInitialText?: string;
  editingInitialImages?: acp.ImageContent[];
  editingError?: string | null;
  editingDisabled?: boolean;
  onStartEdit?: (turn: ChatTurn) => void;
  onCancelEdit?: () => void;
  onSubmitEdit?: (text: string, images: acp.ImageContent[]) => void;
  onBranchAfterTurn?: (turn: ChatTurn) => void;
}

/**
 * The only workspace child that subscribes to the live conversation.
 *
 * Each streamed token replaces that conversation object. Subscribing here means
 * the chat thread reconciles, while the workspace shell and the review panel
 * beside it keep the render they already committed.
 */
export function WorkspaceChatPane({
  sessionId,
  session,
  taskId,
  projectId,
  workspaceId,
  userName,
  pendingTurn,
  pendingSetup,
  sessionSetups,
  skills,
  roles,
  targetAgentCli,
  intentModel,
  prepareQueue,
  projectSelected,
  managed,
  managedIdentity,
  managedPermissions,
  managedDraft,
  sendBlock,
  missingDirectory,
  remote,
  targetAgentReadiness,
  showContextBar,
  onSend,
  onStop,
  onRespondToPermission,
  sessions,
  onSelectSession,
  pendingEdits,
  onCheckEdits,
  branchWarnings,
  onDismissBranchWarnings,
  editingTurnId,
  editingInitialText,
  editingInitialImages,
  editingError,
  editingDisabled,
  onStartEdit,
  onCancelEdit,
  onSubmitEdit,
  onBranchAfterTurn,
}: WorkspaceChatPaneProps) {
  const { t } = useTranslation();
  const chatStore = useChatStore();
  const conversation = useStore(chatStore, (state) =>
    sessionId === null ? undefined : state.conversations[sessionId],
  );
  const queryClient = useQueryClient();
  const paused = useStore(
    chatStore,
    (state) => sessionId !== null && state.queues[sessionId]?.paused === true,
  );
  const onSteer = useSteering(
    sessionId,
    conversation?.isResponding && !conversation.pendingPermissions.length
      ? conversation.activeTurnId
      : undefined,
  );
  const queueTarget =
    session &&
    session.id === sessionId &&
    !sendBlock &&
    managedIdentity !== null
      ? (() => {
          const { id, workspaceId } = session;
          const agentRef = targetAgentCli ?? session.agentRef;
          const modelKey = pendingModelKey(
            { sessionId: id, projectId: null, taskId: null },
            agentRef,
          );
          const switching = session.agentRef !== agentRef;
          const applied = () => {
            const state = usePendingAgentStore.getState();
            if (intentModel && state.models[modelKey] === intentModel)
              state.clearPendingModel(modelKey);
          };
          const ready = () => {
            // Never use a queued follow-up as a managed first dispatch. A changed
            // directory or an unresolved first delivery needs user review.
            if (managedIdentity !== undefined) {
              const info = queryClient
                .getQueryData<ListManagedResponse>(managedChatKey)
                ?.chats.find((c) => c.workspaceId === workspaceId);
              if (
                !info ||
                info.identity !== managedIdentity ||
                info.state !== "available" ||
                (info.sessionId === id &&
                  info.delivery !== "accepted" &&
                  info.delivery !== "acknowledged")
              )
                return false;
            }
            const latest = queryClient
              .getQueryData<Session[]>(sessionKeys.sessions)
              ?.find((row) => row.id === id);
            const pending = usePendingAgentStore.getState().switches[id];
            const workspace = queryClient
              .getQueryData<Workspace[]>(workspaceKeys.workspaces)
              ?.find((row) => row.id === workspaceId);
            const statuses = queryClient.getQueryData<AgentRuntimeStatus[]>(
              agentRuntimeKeys.agentRuntimeStatus,
            );
            return (
              !missingWorkspaceDirectory(workspace) &&
              (!statuses ||
                statuses.some(
                  (row) => row.agentRef === agentRef && row.status === "ready",
                )) &&
              latest?.workspaceId === workspaceId &&
              (pending ?? latest?.agentRef) === agentRef &&
              (latest?.agentRef === agentRef ||
                (switching && pending === agentRef)) &&
              (usePendingAgentStore.getState().models[modelKey] ??
                intentModel) === intentModel
            );
          };

          return {
            identity: JSON.stringify(
              managedIdentity === undefined
                ? [workspaceId, agentRef]
                : [workspaceId, agentRef, managedIdentity],
            ),
            ready,
            ...(switching || intentModel
              ? {
                  intent: {
                    model: intentModel,
                    prepare: switching ? prepareQueue : undefined,
                    applied,
                  },
                }
              : {}),
          };
        })()
      : undefined;
  const canChat =
    (targetAgentCli !== null || managedDraft === true) &&
    (session
      ? session.status === "running" || conversation?.isLoaded === true
      : projectSelected);
  // The send button alone carries this hint: the composer must stay typable
  // so the picker next to it can fix the state, and it only applies where the
  // whole-composer hint does not, so the two bubbles never compete.
  // A missing folder outranks every agent-side reason: none of them can clear while the
  // checkout is gone, and they would point the user at the agent instead of the folder.
  const guidance = useStore(chatStore, (s) =>
    sessionId ? s.guidance[sessionId]?.status : undefined,
  );
  const sendDisabledHint =
    (guidance === "unknown"
      ? t("chat.steer.unknown")
      : guidance === "pending" && !conversation?.isResponding
        ? t("chat.steer.pending")
        : undefined) ??
    sendBlock ??
    (targetAgentCli === null
      ? t("chat.pickAgent")
      : canChat && missingDirectory !== null
        ? t("chat.workspaceDirectoryMissing")
        : canChat && targetAgentReadiness === "blocked"
          ? t("chat.pickAvailableAgent")
          : canChat && remote?.isConnectionDeleted
            ? t("remoteProject.deleted.hint")
            : canChat && remote?.connection?.state.kind === "reconnecting"
              ? t("remoteProject.sendWaits")
              : undefined);
  // A failed background session-create settles onto the draft conversation, so
  // the conversation error already covers the start-up failure path. A pending
  // send has no conversation to settle onto and carries its own.
  const chatError = conversation?.error ?? pendingTurn?.error ?? null;
  // The pending turn is appended rather than pushed into the store, since the
  // session it would be keyed under does not exist while it is on screen. It is
  // what flips `ChatView` out of the landing layout on the send itself.
  const recordedTurns = conversation?.turns ?? NO_TURNS;
  const turns = useMemo(
    () =>
      pendingTurn === null ? recordedTurns : [...recordedTurns, pendingTurn],
    [pendingTurn, recordedTurns],
  );
  // Session setup owns its own status row; once prompting begins, the ordinary
  // response indicator starts from the turn's later response-phase timestamp.
  const isResponding =
    (conversation?.isResponding ?? false) ||
    pendingTurn?.status === "streaming";
  const visibleSessionSetups =
    pendingTurn !== null
      ? pendingSetup === null
        ? NO_SETUPS
        : [pendingSetup]
      : sessionSetups;
  const operations = useRemoteOperations(remote === null ? null : sessionId);
  const remoteWork = operations.data;
  const tasksPanel = useContext(BackgroundTasksContext);
  useFilesAfterRemoteWork(remoteWork?.operations, projectId);
  const remoteOperations = remoteWork?.operations ?? NO_OPERATIONS;
  const skillLoads = remoteWork?.skillLoads;
  const serverName = remoteWork?.server ?? remote?.connection?.name ?? "";
  const problems = [
    remoteWork?.checkProblem &&
      t("chat.remoteCheck.failing", {
        server: serverName,
        problem: remoteWork.checkProblem,
      }),
    remoteWork?.toolsMissed &&
      t("chat.remoteTools.missed", { server: serverName }),
    remoteWork?.instructionsProblem &&
      t("chat.remoteInstructions.failing", {
        server: serverName,
        problem: describeInstructionsProblem(remoteWork.instructionsProblem, t),
      }),
  ].filter((text) => typeof text === "string");
  const waitsForUser = remoteWork?.waitsForUser === true && !isResponding;
  const unknownOutcomes = remoteOperations.filter((operation) =>
    remoteWork?.untoldUnknown.includes(operation.id),
  );
  const currentTurns = useMemo(
    () =>
      withLatestSkills(
        withLatestOperations(turns, remoteOperations),
        skillLoads,
      ),
    [remoteOperations, skillLoads, turns],
  );
  // The host may have begun turns while nobody was listening to its announcements.
  const isLoaded = conversation?.isLoaded === true;
  const followsHost = remote !== null && isLoaded;
  useEffect(() => {
    if (followsHost && sessionId !== null)
      void chatStore.getState().followTurns(sessionId);
  }, [chatStore, followsHost, sessionId]);
  const lastTurn = conversation?.turns.at(-1);
  // Output has begun once the live turn carries any item; until then the turn is
  // still starting up (session creation or the wait for the first token).
  const isStreaming =
    (conversation?.isResponding ?? false) && (lastTurn?.items.length ?? 0) > 0;
  // A selected session always owns a thread, so treat it as loading until its
  // history has landed (or failed). This also covers the render between selecting
  // the session and loadSession flipping isLoading on — without it the composer
  // would bounce back to the landing layout for a frame when switching sessions.
  const isLoadingHistory =
    session !== undefined &&
    conversation?.isLoaded !== true &&
    conversation?.error == null;
  const availableCommands = conversation?.availableCommands ?? null;
  const skillExclusions = useServerSkillExclusions(remote !== null);
  const discoveredCommands = useDiscoveredCommands({
    sessionId,
    hasReport: availableCommands !== null,
    isLoadingHistory,
    agentRef: targetAgentCli,
    workspaceId,
    directoryMissing: missingDirectory !== null,
    managedDraft,
  });
  const inheritedTurns = inheritedTurnCount(session, turns);
  const branchOriginId = session?.parentSessionId;
  const branchOrigin = branchOriginId
    ? sessions?.find((candidate) => candidate.id === branchOriginId)
    : undefined;
  const branchDivider =
    session &&
    session.forkKind === "after_turn" &&
    session.parentSessionId !== undefined
      ? {
          afterInheritedCount: inheritedTurns,
          inheritedLabel: t("chat.branch.inheritedDivider"),
          startLabel: t("chat.branch.newBranchStart"),
          ...(inheritedTurns > 0
            ? {
                detail: t("chat.branch.inheritedOrigin", {
                  title: branchOrigin?.title ?? t("chat.branch.sourceDeleted"),
                }),
              }
            : {}),
        }
      : undefined;
  const actionsDisabled =
    editingDisabled === true ||
    isResponding ||
    isLoadingHistory ||
    (conversation?.pendingPermissions.length ?? 0) > 0;
  const messageActions =
    onStartEdit || onBranchAfterTurn
      ? {
          editingTurnId,
          editingInitialText,
          editingInitialImages,
          editingError,
          editingDisabled,
          actionsDisabled,
          onStartEdit: onStartEdit && session ? onStartEdit : undefined,
          onCancelEdit,
          onSubmitEdit,
          onBranchAfterTurn:
            onBranchAfterTurn && session ? onBranchAfterTurn : undefined,
        }
      : undefined;

  const chat = (
    <VersionContext.Provider
      value={
        session && onSelectSession
          ? {
              session,
              sessions: sessions ?? [session],
              select: onSelectSession,
            }
          : null
      }
    >
      <ChatView
        branchBar={
          <>
            {pendingEdits ? (
              <div className="flex items-center gap-2 px-3 py-1 text-xs text-muted-foreground">
                {t("chat.branch.unfinished", { total: pendingEdits })}
                <button
                  type="button"
                  className="underline"
                  onClick={onCheckEdits}
                >
                  {t("chat.branch.recheck")}
                </button>
              </div>
            ) : null}
            {session && onSelectSession ? (
              <BranchBar
                session={session}
                sessions={sessions ?? [session]}
                onSelectSession={onSelectSession}
              />
            ) : undefined}
          </>
        }
        branchNotice={
          branchWarnings && branchWarnings.length > 0 ? (
            <SessionBranchNotice
              warnings={branchWarnings}
              onDismiss={() => onDismissBranchWarnings?.()}
            />
          ) : undefined
        }
        branchDivider={branchDivider}
        messageActions={messageActions}
        allowDocuments
        sessionId={sessionId ?? undefined}
        taskId={taskId}
        projectId={projectId}
        workspaceId={workspaceId}
        turns={currentTurns}
        modelChanges={conversation?.modelChanges}
        userName={userName}
        isResponding={isResponding}
        sessionSetups={visibleSessionSetups}
        isStreaming={isStreaming}
        isLoading={isLoadingHistory}
        error={chatError}
        onRetry={
          session !== undefined &&
          sessionId !== null &&
          conversation?.errorSource === "load" &&
          conversation?.error != null
            ? () => {
                void chatStore
                  .getState()
                  .loadSession(sessionId)
                  .catch(() => {});
              }
            : undefined
        }
        managed={managed}
        managedTitle={
          session?.manualTitle ?? session?.title ?? t("sidebar.newSession")
        }
        pendingPermissions={
          managed && managedPermissions?.length
            ? managedPermissions
            : (conversation?.pendingPermissions ?? [])
        }
        skills={skills}
        skillExclusions={remote === null ? undefined : skillExclusions}
        roles={roles}
        availableCommands={availableCommands}
        discoveredCommands={discoveredCommands}
        disabled={!canChat}
        // An untouched chat cannot send yet, but disabling this picker as
        // part of the composer would make choosing its first agent impossible.
        modelSelectorDisabled={targetAgentCli !== null && !canChat}
        disabledHint={
          canChat
            ? undefined
            : projectSelected
              ? t("chat.pickAgent")
              : t("chat.pickProject")
        }
        sendDisabledHint={sendDisabledHint}
        trailing={
          sessionId !== null && (problems.length > 0 || waitsForUser) ? (
            <div className="flex flex-col gap-1">
              {problems.map((text) => (
                <RemoteProblemNotice key={text} text={text} />
              ))}
              {waitsForUser && <RemoteResultsNotice sessionId={sessionId} />}
            </div>
          ) : undefined
        }
        composerStatus={
          sessionId !== null && remote !== null ? (
            <BackgroundTasksButton work={remoteWork} />
          ) : undefined
        }
        locatedOperation={tasksPanel?.located}
        transcriptFooter={
          unknownOutcomes.length > 0 ? (
            <UnknownOutcomes server={serverName} operations={unknownOutcomes} />
          ) : undefined
        }
        // A persisted or optimistic session already fixes its project and
        // execution context, so the pickers only belong to a blank composer.
        contextBar={showContextBar ? <ComposerContextBar /> : undefined}
        landingHint={
          remote === null
            ? undefined
            : remote.isConnectionDeleted
              ? t("remoteProject.deleted.hint")
              : t("remoteProject.mode.landing", {
                  name:
                    remote.connection?.name ??
                    t("remoteProject.machine.server"),
                  path: remote.path,
                })
        }
        // Failures land in chatError; the rejection also lets the composer
        // restore unsent text when the surface never left the draft.
        queueTarget={queueTarget}
        onSteer={onSteer}
        onQueue={
          queueTarget &&
          sessionId &&
          (isResponding || paused) &&
          !conversation?.isLoading
            ? (text) =>
                chatStore.getState().enqueue(sessionId, text, queueTarget)
            : undefined
        }
        onSend={onSend}
        // A pending send has no session to stop — abandoning it before its
        // handshake resolves is what stops it. The parent owns that token.
        onStop={onStop}
        onRespondToPermission={onRespondToPermission}
      />
    </VersionContext.Provider>
  );
  return (
    <OperationsUnconfirmed.Provider
      value={remote !== null && isUnconfirmed(remote, remoteWork)}
    >
      {chat}
    </OperationsUnconfirmed.Provider>
  );
}

/** Says why the project's instructions were not read, in the user's language. */
function describeInstructionsProblem(
  problem: RemoteInstructionsProblem,
  t: ReturnType<typeof useTranslation>["t"],
): string {
  const { kind, ...details } = problem;
  return t(`chat.remoteInstructions.problem.${kind}`, details);
}

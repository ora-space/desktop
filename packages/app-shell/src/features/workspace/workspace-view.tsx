import { selectableValues } from "@ora/chat";
import {
  managedModelOption,
  managedChatKey,
  useManagedPermissions,
} from "../../state/hooks/use-managed-chats";
import { useManagedSelection } from "../../state/hooks/use-managed-selection";
import { useAgentDiscovery } from "../../state/hooks/use-agent-discovery";
import {
  activeModelReviewSession,
  persistManagedIntent,
} from "../../state/stores/draft-sessions-store";
import { ManagedPendingButton } from "./managed-chat-tree";
import { ManagedDirectory } from "./managed-directory";
import { rememberVersion, entryId, unfinished } from "../chat/entry-versions";
import type * as acp from "@agentclientprotocol/sdk";
import { useEffect, useMemo, useRef, useState } from "react";
import { Button, toast } from "@ora/ui";
import {
  RemoteContractError,
  type BranchSessionWarning,
  type CheckSessionBranchRiskResponse,
  type SelectedSkill,
  type Session,
} from "@ora/contracts";
import type { SkillPicks } from "@ora/editor/composer";
import { useTranslation } from "react-i18next";
import { useStore } from "zustand";
import {
  IconBrandGit,
  IconFolder,
  IconGitBranch,
  IconLayoutSidebarLeftExpand,
  IconPlayerPlay,
} from "@tabler/icons-react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useProjects } from "../../state/hooks/use-projects";
import { useTasks } from "../../state/hooks/use-tasks";
import { ScheduledTaskManager } from "../scheduled-task/scheduled-task-manager";
import { NativeSessionsPane } from "../native-sessions/native-sessions-pane";
import { useSessions } from "../../state/hooks/use-sessions";
import { useSkills } from "../../state/hooks/use-skills";
import { useAgents } from "../../state/hooks/use-agents";
import { useWorkspaces } from "../../state/hooks/use-workspaces";
import { useWorkspaceRoot } from "../../state/hooks/use-workspace-cwd";
import { useOpenRemoteProject } from "../../state/hooks/use-remote-projects";
import { useRemoteWorkspace } from "../../state/hooks/use-remote-workspace";
import { sessionKeys } from "../../state/data/sessions";
import { refreshWorkspaceReview } from "../../state/data/workspace-review";
import { refreshWorkspaceDirectories } from "../../state/data/workspace";
import { describeChatError } from "../../i18n/contract-error";
import { useContractsClient } from "../../contracts-client-context";
import { stopRemoteTurn } from "./stop-remote-turn";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import { useUiStore } from "../../state/stores/ui-store";
import {
  chatSurfaceTargetKey,
  useTargetAgentCli,
} from "../../state/hooks/use-target-agent-cli";
import { useTargetAgentReadiness } from "../../state/hooks/use-target-agent-readiness";
import { useMissingWorkspaceDirectory } from "../../state/hooks/use-missing-workspace-directory";
import {
  pendingModelKey,
  usePendingAgentStore,
} from "../../state/stores/pending-agent-store";
import { useAgentModelPreferenceStore } from "../../state/stores/agent-model-preference-store";
import { restoreEditingMessage } from "./restore-edit";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { conversationKeyFor } from "../../state/stores/conversation-key";
import { useComposerPluginSelectionStore } from "../../state/stores/composer-plugin-selection-store";
import {
  composerInputHasContent,
  useComposerInputStore,
} from "../../state/stores/composer-input-store";
import { useDraftSessionsStore } from "../../state/stores/draft-sessions-store";
import {
  DraftSendAbandonedError,
  noteFailedSendSession,
  reparkDraftComposerContent,
} from "../../state/session-drafts";
import { useChatStore } from "../../chat-store-context";
import { DragRegion } from "../../components/drag-region";
import { WindowControls } from "../../components/window-controls";
import { expandPromptRoleTokens } from "../chat/expand-prompt-role-tokens";
import { SessionAgentBanner } from "../chat/session-agent-banner";
import { SessionMcpHealthBanner } from "../chat/session-mcp-health-banner";
import { BranchRiskDialog } from "../chat/branch-risk-dialog";
import {
  buildPromptBlocks,
  extractUserImages,
  resolveForkAnchor,
} from "../chat/branch-helpers";
import {
  SessionHistoryNotices,
  SessionUsageSlot,
  WorkspaceChatPane,
} from "./workspace-chat-pane";
import { isPromptRefusal, type ChatMessage, type ChatTurn } from "@ora/chat";
import {
  type SessionSetupPresentation,
  useSessionSetupStore,
} from "../chat/session-setup";
import { MachineBadge } from "../remote-project/machine-badge";
import { ServerStatus } from "../remote-project/server-status";
import { LocationActionsButton } from "./location-actions-button";
import { WorkspaceDirectoryBanner } from "./workspace-directory-banner";
import { SurfaceLauncher } from "../surface/surface-launcher";
import { WorkflowRunWorkspace } from "../workflow-run/workflow-run-workspace";
import { WorkflowEditor } from "../workflow-editor/workflow-editor";
import { useWorkflowEditorRenderRecovery } from "../workflow-editor/workflow-editor-store";
import { WorkflowSurfaceBoundary } from "./workflow-surface-boundary";
import {
  WorkspaceReviewLayout,
  type WorkspaceReviewContext,
} from "./workspace-review-layout";
import { BackgroundTasksPanel } from "./background-tasks-panel";
import { useWorkspaceDiffLiveSync } from "../../state/hooks/use-workspace-diff-live-sync";

interface WorkspaceViewProps {
  userName: string;
}

/** Inserts a freshly-created entity into query data before the invalidation refetch completes. */
function upsertById<T extends { id: string }>(
  current: T[] | undefined,
  entity: T,
): T[] {
  return [...(current ?? []).filter((item) => item.id !== entity.id), entity];
}

/**
 * Names the chat surface a selection is looking at.
 *
 * Neither half is enough alone: `conversationKeyFor` identifies the direct project
 * Workspace while the local target does not change when a send adopts its
 * session. Together they move on exactly the two transitions that must retire a
 * pending send — navigating elsewhere, and its own conversation taking over.
 */
function chatSurfaceKeyFor(selection: {
  projectId: string | null;
  taskId: string | null;
  sessionId: string | null;
  draftId: string | null;
}): string {
  return `${conversationKeyFor(selection)}|${chatSurfaceTargetKey(selection) ?? ""}`;
}

/** A sent message shown before its surface has a session to key it under. */
interface PendingSend {
  /** The chat surface it was typed on, so it is retired when that surface is not on screen. */
  surfaceKey: string;
  turn: ChatTurn;
  setup: SessionSetupPresentation;
}

interface EditingMessageState {
  sessionId: string;
  turnId: string;
  userMessageSeq: number;
  original: ChatMessage;
  text: string;
  images: acp.ImageContent[];
  error: string | null;
  submitting: boolean;
}

interface PendingBranchAction {
  kind: "edit" | "after_turn";
  session: Session;
  forkFromSeq: number;
  cutoffSeq: number;
  risk: CheckSessionBranchRiskResponse | null;
  edit?: {
    turnId: string;
    original: ChatMessage;
    text: string;
    images: acp.ImageContent[];
  };
}

/**
 * Builds the turn that stands in for a message sent before this surface holds a
 * persisted session id.
 *
 * Nothing can be keyed in the chat store under a session that does not exist
 * yet, so this turn is held by the view instead and is what puts the thread
 * layout, the message and the thinking indicator on screen while the handshake
 * finishes. It mirrors what `sendMessage` materializes so the handover is
 * invisible.
 */
function draftTurn(text: string, images: acp.ImageContent[]): ChatTurn {
  const createdAt = Date.now();
  return {
    id: crypto.randomUUID(),
    userMessage: {
      kind: "message",
      id: crypto.randomUUID(),
      role: "user",
      content: text.trim(),
      ...(images.length === 0
        ? {}
        : {
            structuredContent: images.map((image) => ({
              type: "image" as const,
              ...image,
            })),
          }),
      createdAt,
    },
    items: [],
    status: "streaming",
    stopReason: null,
    error: null,
    createdAt,
  };
}

/** Shows useful project/task context until a session is selected, then opens its agent chat. */
export function WorkspaceView({ userName }: WorkspaceViewProps) {
  const { t } = useTranslation();
  const showContractError = useContractErrorToast();

  const { data: projects = [] } = useProjects();
  const tasksQuery = useTasks();
  const tasks = tasksQuery.data ?? [];
  const workspacesQuery = useWorkspaces();
  const workspaces = workspacesQuery.data ?? [];
  const sessionsQuery = useSessions();
  const skillsQuery = useSkills();
  const agentsQuery = useAgents();
  const sessions = sessionsQuery.data ?? [];
  const selection = useWorkspaceSelectionStore((s) => s.selection);
  const sidebarCollapsed = useUiStore((s) => s.sidebarCollapsed);
  const setSidebarCollapsed = useUiStore((s) => s.setSidebarCollapsed);
  const workflowEditorOpen = useUiStore((s) => s.workflowEditorOpen);
  const scheduledTasksOpen = useUiStore((s) => s.scheduledTasksOpen);
  const nativeSessionsOpen = useUiStore((s) => s.nativeSessionsOpen);
  const workflowEditorRecovery = useWorkflowEditorRenderRecovery();
  // Resolved the same way the picker shows it, so first send and model intent
  // target the same agent even while a switch remains client-side.
  const targetAgentCli = useTargetAgentCli(selection);
  // Must resolve before the early returns below: hooks cannot sit behind them,
  // and the send gate reads it in the chat branch.
  const chatStore = useChatStore();
  useWorkspaceDiffLiveSync(chatStore, sessions);
  const client = useContractsClient();
  // Fetches one role's persona content for prompt expansion; a miss is ordinary
  // (the role may have been created before content was required).
  const resolveAgentContent = async (agentId: string) => {
    try {
      return (await client.agent.get({ agentId })).agent;
    } catch {
      return undefined;
    }
  };
  const queryClient = useQueryClient();
  // A message sent before the handshake lands has no session to be keyed under,
  // so the view carries its turn until one exists. Holding it here is what lets
  // the composer slide down and the message appear on the send itself rather
  // than a round trip later.
  const [pendingSends, setPendingSends] = useState<Record<string, PendingSend>>(
    {},
  );
  const surface = chatSurfaceKeyFor(selection);
  const pendingSend = pendingSends[surface] ?? null;
  const setPendingSend = (
    change:
      | PendingSend
      | null
      | ((current: PendingSend | null) => PendingSend | null),
  ) =>
    setPendingSends((prev) => {
      const next =
        typeof change === "function" ? change(prev[surface] ?? null) : change;
      const copy = { ...prev };
      if (next) copy[surface] = next;
      else delete copy[surface];
      return copy;
    });
  const managed = useManagedSelection(
    sessionsQuery.data,
    workspaces,
    tasks,
    tasksQuery.isPending ||
      workspacesQuery.isPending ||
      sessionsQuery.isPending,
  );
  const managedDraft =
    selection.projectId === null &&
    selection.taskId === null &&
    selection.sessionId === null &&
    selection.draftId !== null;

  const intent = managed.data?.chats.find(
    (c) => c.intentId === selection.draftId,
  );
  const session = sessions.find((s) => s.id === selection.sessionId);
  const managedChat = managed.data?.chats.find(
    (c) => c.workspaceId === session?.workspaceId,
  );
  const original =
    managedChat?.sessionId === session?.id ? managedChat : undefined;
  const needsReview = original?.delivery === "unknown";
  const acknowledge = useMutation({
    mutationFn: (target: { intentId: string; sessionId: string }) =>
      client.session.acknowledgeManaged(target),
    onSuccess: () =>
      queryClient.invalidateQueries({ queryKey: managedChatKey }),
    onError: (error) => toast.error(describeChatError(error, t)),
    retry: false,
  });
  const unknownText = useDraftSessionsStore((s) =>
    original && (needsReview || original.delivery === "acknowledged")
      ? s.drafts.find((d) => d.id === original.intentId)?.text
      : undefined,
  );
  const modelReview = useDraftSessionsStore((s) =>
    s.drafts.find(
      (d) =>
        activeModelReviewSession(d) &&
        (d.modelReviewSessionId === selection.sessionId ||
          d.id === selection.draftId),
    ),
  );
  const pickedModel = usePendingAgentStore((s) =>
    modelReview && session && targetAgentCli
      ? s.models[pendingModelKey(selection, targetAgentCli)]
      : undefined,
  );
  const review = useStore(chatStore, (s) =>
    modelReview &&
    session &&
    session.agentRef === targetAgentCli &&
    original?.delivery === "created" &&
    original.intentId === modelReview.id
      ? s.conversations[session.id]
      : undefined,
  );
  const ready =
    review?.isLoaded && !review.isLoading && review.errorSource !== "load";
  const detached =
    ready &&
    (review.providerLost ||
      (session?.status === "stopped" && !review.configOptions.length));
  const catalog = useAgentDiscovery(
    detached ? targetAgentCli : null,
    detached ? (session?.workspaceId ?? null) : null,
  );
  const option = ready ? managedModelOption(review.configOptions) : null;
  const choices = option ? selectableValues(option) : [];
  // A pending or failed load/discovery is not evidence of an empty catalog.
  const defaultAvailable =
    ready &&
    (detached
      ? catalog.isSuccess && !catalog.isFetching && catalog.models.length === 0
      : choices.length === 0);
  const [defaultFor, setDefaultFor] = useState<string | null>(null);
  const defaultConfirmed = defaultAvailable && defaultFor === modelReview?.id;
  const modelConfirmed =
    !modelReview ||
    defaultConfirmed ||
    (ready &&
      pickedModel &&
      (detached
        ? catalog.isSuccess && catalog.models.some((m) => m.id === pickedModel)
        : option?.currentValue === pickedModel &&
          choices.some((v) => v.value === pickedModel)));
  const contentDraftId = selection.draftId ?? modelReview?.id;
  const missingImages = useDraftSessionsStore((s) =>
    s.drafts.some(
      (d) =>
        d.id === contentDraftId &&
        d.retainedAttachments &&
        d.images.length === 0,
    ),
  );
  const sendBlock = missingImages
    ? t("managed.missing")
    : intent?.delivery === "unknown" || needsReview
      ? t("managed.unknown")
      : !modelConfirmed
        ? t("managed.model")
        : intent?.delivery === "acknowledged" ||
            (managedChat && managedChat.state !== "available") ||
            (managedDraft && !managed.isSuccess) ||
            (selection.sessionId !== null && !session)
          ? t("managed.unavailable")
          : undefined;

  // Deliberately process-local: chat navigation and view remounts retain observed setup
  // chrome, while restarting Ora cannot reconstruct it from history.
  const sessionSetups = useSessionSetupStore((state) => state.setups);
  const upsertSessionSetup = useSessionSetupStore((state) => state.upsert);
  const [editingMessage, setEditingMessage] =
    useState<EditingMessageState | null>(null);
  const [pendingBranchAction, setPendingBranchAction] =
    useState<PendingBranchAction | null>(null);
  const [branchWarningsBySession, setBranchWarningsBySession] = useState<
    Record<string, BranchSessionWarning[]>
  >({});
  const [branchBusySessionId, setBranchBusySessionId] = useState<string | null>(
    null,
  );
  // Each handshake has its own token. Stop retires only the visible send.
  const pendingSendToken = useRef(new Map<string, symbol>());

  const project = projects.find((item) => item.id === selection.projectId);
  const task = tasks.find(
    (item) =>
      item.id === selection.taskId && item.projectId === selection.projectId,
  );
  const overviewProject = projects.find(
    (item) => item.id === selection.projectId,
  );
  const selectedWorkspace =
    selection.workflowRunId !== null
      ? undefined
      : selection.taskId !== null
        ? workspaces.find((item) => item.id === task?.workspaceId)
        : workspaces.find(
            (item) =>
              item.projectId === selection.projectId && item.kind === "main",
          );
  const selectedWorkspaceId =
    managedChat?.workspaceId ??
    (selection.workflowRunId !== null
      ? undefined
      : selection.taskId !== null
        ? task?.workspaceId
        : selectedWorkspace?.id);
  const targetAgentReadiness = useTargetAgentReadiness(selection);
  // A deleted project folder still opens here; naming it is what keeps an empty model list
  // and a refused send from reading as an agent or plugin fault.
  const missingDirectory = useMissingWorkspaceDirectory(selectedWorkspaceId);
  const { root: workspaceRoot } = useWorkspaceRoot(selectedWorkspaceId);
  const remote = useRemoteWorkspace(selectedWorkspaceId);
  useOpenRemoteProject(
    remote,
    selectedWorkspaceId,
    selection.projectId,
    conversationKeyFor(selection),
  );

  useEffect(() => {
    if (session) rememberVersion(session);
  }, [session]);
  const conversationSessionId = selection.sessionId;
  // Memoized: WorkspaceReviewLayout keys per-scope restore off this object's
  // identity. Streaming tokens update the chat pane, not this shell, so the
  // object stays stable for the life of the selected task or project.
  const reviewContext = useMemo<WorkspaceReviewContext>(
    () =>
      task !== undefined && project !== undefined
        ? {
            kind: "task",
            taskId: task.id,
            projectId: project.id,
            workspaceId: task.workspaceId,
          }
        : project !== undefined && selectedWorkspaceId !== undefined
          ? {
              kind: "project",
              projectId: project.id,
              workspaceId: selectedWorkspaceId,
            }
          : { kind: "none" },
    [project, task, selectedWorkspaceId],
  );
  // Booleans, not the conversation. A token replaces the conversation object
  // but leaves these flags alone, and useStore bails out on Object.is, so the
  // shell does not reconcile the review panel beside the thread.
  const conversationIsLoading = useStore(
    chatStore,
    (state) =>
      conversationSessionId !== null &&
      state.conversations[conversationSessionId]?.isLoading === true,
  );
  const conversationIsLoaded = useStore(
    chatStore,
    (state) =>
      conversationSessionId !== null &&
      state.conversations[conversationSessionId]?.isLoaded === true,
  );
  const conversationHasError = useStore(
    chatStore,
    (state) =>
      conversationSessionId !== null &&
      state.conversations[conversationSessionId]?.error != null,
  );

  // Deriving what to show rather than clearing on a transition is what makes the
  // handover atomic: the render that adopts the session both retires this turn
  // and shows the real one, with no frame carrying neither or both.
  const pendingTurn =
    pendingSend?.surfaceKey === chatSurfaceKeyFor(selection)
      ? pendingSend.turn
      : null;

  useEffect(() => {
    if (
      session !== undefined &&
      !conversationIsLoading &&
      !conversationIsLoaded &&
      !conversationHasError
    ) {
      // A browser refresh replaces the in-memory chat store without stopping the backend-owned
      // process, so a selected session can still be Running while its local history is empty.
      void chatStore
        .getState()
        .loadSession(session.id)
        .then(() => sessionsQuery.refetch())
        .catch(() => undefined);
    }
  }, [
    chatStore,
    conversationHasError,
    conversationIsLoaded,
    conversationIsLoading,
    session,
    sessionsQuery,
  ]);

  /**
   * Sends into the selected session, or creates one atomically on first send.
   *
   * `displayText` is what the transcript shows while
   * the agent receives `agentText` (used to hide a workflow reminder); images
   * remain structured prompt blocks. `selectedSkills` names the exact Skills
   * behind the `$skill` mentions, which the text alone cannot.
   */
  const intentModel = usePendingAgentStore((state) =>
    targetAgentCli
      ? state.models[pendingModelKey(selection, targetAgentCli)]
      : undefined,
  );
  const prepareBoundSend = (session: Session) => {
    // A move the picker recorded is paid for here rather than when it was
    // chosen: rebinding tears the current agent's connection down, which at
    // click time could have been mid-reply. Running it inside `prepare` means
    // a CLI that refuses the move fails the send it was part of, leaving the
    // message and the pending pick intact to retry.
    // Only the binding decides whether a recorded pick is a move: a record
    // naming the CLI this session already runs on is one the user withdrew by
    // arriving back where they started, and committing it would be refused.
    const recorded = usePendingAgentStore.getState().switches[session.id];
    const pendingSwitch = recorded === session.agentRef ? undefined : recorded;
    const handoffSetup: SessionSetupPresentation | undefined =
      pendingSwitch === undefined
        ? undefined
        : {
            id: crypto.randomUUID(),
            turnIndex:
              chatStore.getState().conversations[session.id]?.turns.length ?? 0,
            status: "connecting",
            startedAt: Date.now(),
          };
    if (handoffSetup !== undefined) {
      upsertSessionSetup(session.id, handoffSetup);
    }
    const prepare =
      pendingSwitch === undefined || handoffSetup === undefined
        ? undefined
        : async () => {
            const modelKey = pendingModelKey(selection, pendingSwitch);
            let response: Awaited<
              ReturnType<typeof client.session.switchAgent>
            >;
            // A stream of this session may bring newer options than the switch answers with.
            const fetchedFrom = chatStore
              .getState()
              .optionsFetchedFrom(session.id);
            try {
              response = await client.session.switchAgent({
                sessionId: session.id,
                agentRef: pendingSwitch,
                model: usePendingAgentStore.getState().models[modelKey] ?? null,
              });
            } catch (error) {
              const failedSetup: SessionSetupPresentation = {
                ...handoffSetup,
                status: "failed",
                durationMs: Math.max(0, Date.now() - handoffSetup.startedAt),
              };
              upsertSessionSetup(session.id, failedSetup);
              throw error;
            }
            useManagedPermissions.getState().set(session.id, false);
            usePendingAgentStore.getState().clearPendingSwitch(session.id);
            usePendingAgentStore.getState().clearPendingModel(modelKey);
            queryClient.setQueryData<Session[]>(
              sessionKeys.sessions,
              (current) => upsertById(current, response.session),
            );
            // Recorded against the session being moved, so
            // the transcript is marked where the move actually takes effect.
            chatStore
              .getState()
              .adoptSwitchedAgent(
                session.id,
                response.configOptions,
                fetchedFrom,
              );
            const completedSetup: SessionSetupPresentation = {
              ...handoffSetup,
              status: "connected",
              durationMs: Math.max(0, Date.now() - handoffSetup.startedAt),
            };
            upsertSessionSetup(session.id, completedSetup);
            return { availableCommands: response.availableCommands };
          };
    // A model recorded against the agent this session already runs on had nowhere to go
    // while the session held no provider, so it travels with the send that attaches one. A
    // pending move carries its own into `switchAgent` above, and the session it creates is
    // attached before the prompt, so the two never both apply.
    const boundModelKey =
      pendingSwitch === undefined
        ? pendingModelKey(selection, session.agentRef)
        : null;
    const boundModel =
      boundModelKey === null
        ? undefined
        : usePendingAgentStore.getState().models[boundModelKey];

    return { prepare, boundModelKey, boundModel };
  };
  const dispatchSend = async (
    displayText: string,
    agentText: string | undefined,
    images: acp.ImageContent[] = [],
    selectedSkills: SelectedSkill[] = [],
    draftText = displayText,
    draftImages = images,
  ) => {
    if (targetAgentCli === null || sendBlock)
      throw new Error(sendBlock ?? t("chat.pickAgent"));
    const currentKey = conversationKeyFor(selection);
    if (session) {
      const { prepare, boundModelKey, boundModel } = prepareBoundSend(session);
      // Role expansion may have yielded since the composer checked the gate.
      if (
        modelReview &&
        !defaultConfirmed &&
        (!boundModel || boundModel !== pickedModel)
      )
        throw new Error(t("managed.model"));
      let firstAccepted = false;
      try {
        await chatStore.getState().sendMessage({
          oraSessionId: session.id,
          onPromptAccepted: () => {
            firstAccepted = true;
            if (managedChat)
              void queryClient.invalidateQueries({ queryKey: managedChatKey });
          },
          ...(managedChat?.sessionId === session.id &&
          managedChat.delivery === "created"
            ? { managedIntentId: managedChat.intentId }
            : {}),
          text: displayText,
          agentText,
          images,
          selectedSkills,
          ...(defaultConfirmed || boundModel === undefined
            ? {}
            : { model: boundModel }),
          prepare,
        });
        // Cleared only after the send returns: a prompt that never reached the agent leaves the
        // pick intact, so the retry still carries it into the attach that eventually succeeds.
        if (managedChat)
          void queryClient.invalidateQueries({ queryKey: managedChatKey });
        if (
          boundModelKey !== null &&
          boundModel !== undefined &&
          usePendingAgentStore.getState().models[boundModelKey] === boundModel
        ) {
          usePendingAgentStore.getState().clearPendingModel(boundModelKey);
        }
      } catch (error) {
        if (
          original?.delivery === "created" &&
          isPromptRefusal(error, firstAccepted)
        )
          noteFailedSendSession(error, session.id, {
            projectId: null,
            taskId: null,
          });
        if (
          original?.delivery === "created" &&
          !firstAccepted &&
          error instanceof RemoteContractError &&
          error.code === "agent_model_discovery_failed"
        ) {
          // The stream already supplied the new options. Keep the original
          // intent unclaimed and require fresh consent on this binding.
          if (boundModelKey)
            usePendingAgentStore.getState().clearPendingModel(boundModelKey);
          setDefaultFor(null);
          useDraftSessionsStore
            .getState()
            .requireModelChoice(original.intentId, session.id);
        }
        throw error;
      } finally {
        // Connection failures can stop the provider process, so refresh the persisted
        // lifecycle snapshot after every finite prompt without polling idle sessions.
        await Promise.all([
          sessionsQuery.refetch(),
          refreshWorkspaceReview(queryClient, session.workspaceId),
        ]);
      }
      return;
    }
    if (!managedDraft && project === undefined)
      throw new Error(t("managed.unavailable"));

    // Show the turn before waiting on anything. The handshake can still be open
    // here — the composer never blocks on it — and this is what makes the send
    // land on screen immediately instead of after the round trip.
    if (managedDraft && pendingSendToken.current.has(surface))
      throw new Error(t("managed.unavailable"));
    const token = Symbol();
    pendingSendToken.current.set(surface, token);
    const surfaceKey = chatSurfaceKeyFor(selection);
    const setupStartedAt = Date.now();
    const setupId = crypto.randomUUID();
    setPendingSend({
      surfaceKey,
      turn: draftTurn(displayText, images),
      setup: {
        id: setupId,
        turnIndex: 0,
        status: "connecting",
        startedAt: setupStartedAt,
      },
    });
    let started: Awaited<ReturnType<typeof client.session.start>>;
    let modelUnconfirmed = false;
    let requestedModel: string | undefined;
    const draftIdAtSend = selection.draftId;
    // Hide × for the whole handshake and persistence operation.
    if (draftIdAtSend !== null) {
      useDraftSessionsStore.getState().beginSend(draftIdAtSend);
    }
    const endDraftSend = () => {
      if (pendingSendToken.current.get(surface) === token)
        pendingSendToken.current.delete(surface);
      if (draftIdAtSend !== null) {
        useDraftSessionsStore.getState().endSend(draftIdAtSend);
      }
    };
    // A second message may already occupy the original composer. Recover the
    // failed first message on a separate draft without changing the selection.
    const restoreFirstSend = () => {
      const newer = useComposerInputStore.getState().byKey[currentKey];
      const separate = newer && composerInputHasContent(newer);
      const recoveryId = separate
        ? useDraftSessionsStore.getState().createRecoveryDraft({
            projectId: project?.id ?? null,
            taskId: selection.taskId,
          })
        : draftIdAtSend;
      if (recoveryId !== null)
        reparkDraftComposerContent({
          draftId: recoveryId,
          text: draftText,
          images: draftImages,
        });
      if (separate && recoveryId !== null) {
        // The submitted attachment markers belong to the recovered draft.
        // Leaving them on the new text would incorrectly require reattachment.
        if (draftIdAtSend !== null)
          useDraftSessionsStore.getState().updateContent(draftIdAtSend, {
            text: newer.text,
            images: newer.images,
            retainedDocuments:
              !!newer.documents?.length || newer.documentsExpired === true,
          });
        throw new DraftSendAbandonedError(recoveryId);
      }
    };
    /** Restores a draft-owned payload when Stop or navigation abandons this handshake. */
    const abandonDraftSend = (): void => {
      if (
        pendingSendToken.current.has(surface) &&
        pendingSendToken.current.get(surface) !== token
      )
        return;
      setPendingSend(null);
      endDraftSend();
      restoreFirstSend();
      if (draftIdAtSend === null) return;
      throw new DraftSendAbandonedError();
    };
    try {
      // Keep this inside the failed-turn path so missing task data produces
      // a visible error and a retryable draft, never a main-workspace session.
      if (selection.taskId !== null && task === undefined) {
        throw new Error(
          "The selected task is not loaded. Please wait and try again.",
        );
      }
      if (!managedDraft && selectedWorkspaceId === undefined) {
        throw new Error("No workspace is available for this chat");
      }
      const modelKey = pendingModelKey(selection, targetAgentCli);
      // Falls back to the preference the picker is already labelling this
      // surface with, so a chat started without opening the picker begins on
      // the model shown rather than on the agent's own default. A remembered
      // model the agent no longer offers is not filtered here: the backend
      // applies an intent only when the new session reports that exact value,
      // which lands on the same default the label falls back to.
      const model =
        usePendingAgentStore.getState().models[modelKey] ??
        useAgentModelPreferenceStore.getState().models[targetAgentCli] ??
        null;
      if (managedDraft && draftIdAtSend !== null) {
        requestedModel = model ?? undefined;
        if (!persistManagedIntent(draftIdAtSend))
          throw new Error(t("managed.saveFailed"));
        started = await client.session.startManaged({
          intentId: draftIdAtSend,
          agentRef: targetAgentCli,
          model,
        });
        const actual = managedModelOption(started.configOptions);
        modelUnconfirmed =
          model !== null &&
          (!actual ||
            actual.currentValue !== model ||
            !selectableValues(actual).some((v) => v.value === model));
        // Persist the review target before delivery. A restart loses the
        // in-memory pick, so the user must confirm against the real session.
        if (model !== null)
          useDraftSessionsStore
            .getState()
            .requireModelChoice(draftIdAtSend, started.session.id);
        if (modelUnconfirmed) {
          usePendingAgentStore
            .getState()
            .clearPendingModel(
              pendingModelKey(
                { ...selection, sessionId: started.session.id },
                targetAgentCli,
              ),
            );
        }
        await queryClient.invalidateQueries({ queryKey: managedChatKey });
      } else {
        if (!selectedWorkspaceId) throw new Error(t("managed.unavailable"));
        started = await client.session.start({
          workspaceId: selectedWorkspaceId,
          agentRef: targetAgentCli,
          model,
        });
      }
      usePendingAgentStore.getState().clearPendingModel(modelKey);
    } catch (error) {
      // The message never reached an agent, so it stays on screen carrying the
      // failure rather than disappearing with the composer's optimistic clear.
      if (managedDraft)
        void queryClient.invalidateQueries({ queryKey: managedChatKey });
      const message = describeChatError(error, t);
      // Start resolves the workspace folder first; a refusal is the earliest evidence that the
      // folder vanished after the list last probed it, so the banner and send gate catch up.
      if (
        error instanceof RemoteContractError &&
        error.code === "workspace_unavailable"
      ) {
        void refreshWorkspaceDirectories(queryClient);
      }
      const setupDurationMs = Math.max(0, Date.now() - setupStartedAt);
      if (token !== pendingSendToken.current.get(surface)) {
        // Stop already cleared pendingSend; still drop it if a later path only
        // bumped the token, so returning to this surface cannot resurrect a
        // forever-streaming optimistic turn.
        abandonDraftSend();
        return;
      }
      setPendingSend((current) =>
        current === null
          ? null
          : {
              ...current,
              turn: { ...current.turn, status: "failed", error: message },
              setup: {
                id: setupId,
                turnIndex: 0,
                status: "failed",
                startedAt: setupStartedAt,
                durationMs: setupDurationMs,
              },
            },
      );
      // Composer already cleared locally; re-park so a surface that never left
      // the draft (or the composer's reject handler) can put the text back.
      endDraftSend();
      restoreFirstSend();
      throw error;
    }
    // Stopped, or the user moved on while the handshake ran. The surface check is
    // not just cosmetic: proceeding would select the session below and drag the
    // user back to a chat they had left.
    if (token !== pendingSendToken.current.get(surface)) {
      if (!managedDraft)
        await client.session.delete({ sessionId: started.session.id });
      abandonDraftSend();
      return;
    }
    const selectionAfterStart = useWorkspaceSelectionStore.getState().selection;
    const stillSelected =
      chatSurfaceKeyFor(selectionAfterStart) === surfaceKey &&
      selectionAfterStart.draftId === draftIdAtSend;
    if (!stillSelected && !managedDraft) {
      await client.session.delete({ sessionId: started.session.id });
      abandonDraftSend();
      return;
    }
    const sessionId = started.session.id;
    const setup: SessionSetupPresentation = {
      id: setupId,
      turnIndex: 0,
      status: "connected",
      startedAt: setupStartedAt,
      durationMs: Math.max(0, Date.now() - setupStartedAt),
    };
    setPendingSend((current) =>
      current === null ? null : { ...current, setup },
    );
    upsertSessionSetup(sessionId, setup);
    const workspaceId = started.session.workspaceId;
    const draftId = draftIdAtSend;
    const projectId = project?.id ?? null;
    const taskId = selection.taskId;
    let accepted = false;
    let retryModel: string | undefined;
    try {
      queryClient.setQueryData<Session[]>(sessionKeys.sessions, (current) =>
        upsertById(current, started.session),
      );
      chatStore.getState().setConfigOptions(sessionId, started.configOptions);
      if (draftId !== null && !managedDraft) {
        useDraftSessionsStore.getState().bindToSession(draftId, sessionId);
      }
      // Composer-local stores follow the conversation onto its final session id
      // before the optimistic turn changes surfaces.
      useComposerPluginSelectionStore.getState().rekey(currentKey, sessionId);
      useComposerInputStore.getState().rekey(currentKey, sessionId);
      const selectionStore = useWorkspaceSelectionStore.getState();
      if (stillSelected && taskId === null) {
        selectionStore.selectSessionBeforeTask(sessionId, projectId);
      } else if (stillSelected && taskId !== null && projectId !== null) {
        selectionStore.selectSession(sessionId, taskId, projectId);
      }
      if (modelUnconfirmed) {
        // Keep the created session: only its actual options can resolve the
        // mismatch. A second discovery in the neutral directory cannot.
        setPendingSend(null);
        useManagedPermissions.getState().set(currentKey, false);
        toast.error(t("managed.model"));
        throw new Error(t("managed.model"));
      }
      // `sendMessage` materializes its own turn before its first `await`, so the
      // pending one is released in the same synchronous stretch without a blank frame.
      const sent = chatStore.getState().sendMessage({
        oraSessionId: sessionId,
        onPromptAccepted: () => {
          accepted = true;
          if (managedDraft)
            void queryClient.invalidateQueries({ queryKey: managedChatKey });
        },
        managedIntentId: managedDraft
          ? (draftIdAtSend ?? undefined)
          : undefined,
        model: requestedModel,
        text: displayText,
        agentText,
        images,
        selectedSkills,
        prepare: async () => {
          try {
            if (
              managedDraft &&
              draftId &&
              useManagedPermissions.getState().enabled.has(currentKey)
            ) {
              const current = (await client.session.listManaged({})).chats.find(
                (c) => c.workspaceId === started.session.workspaceId,
              );
              if (!current?.identity) throw new Error(t("managed.unavailable"));
              await client.session.setManagedAutoAllow({
                expectedIdentity: current.identity,
                expectedAgentRef: started.session.agentRef,
                sessionId,
                enabled: true,
              });
              useManagedPermissions.getState().set(currentKey, false);
              void queryClient.invalidateQueries({ queryKey: managedChatKey });
            }
            queryClient.setQueryData<Session[]>(
              sessionKeys.sessions,
              (current) => upsertById(current, started.session),
            );
          } finally {
            // Even a cache update failure must not leave a muted row pointing at
            // a session that the backend already persisted.
            if (!managedDraft && draftId !== null) {
              useDraftSessionsStore.getState().removeCommitted([sessionId]);
            }
          }
          if (projectId !== null)
            useUiStore.getState().expandProject(projectId);
          if (taskId !== null) {
            useUiStore.getState().expandTask(taskId);
          }
          return { availableCommands: started.availableCommands };
        },
      });
      setPendingSend(null);
      await sent;
    } catch (error) {
      if (managedDraft && draftId && !accepted && !modelUnconfirmed) {
        if (
          error instanceof RemoteContractError &&
          error.code === "agent_model_discovery_failed"
        )
          useDraftSessionsStore
            .getState()
            .requireModelChoice(draftId, sessionId);
        else retryModel = requestedModel;
      }
      // The composer puts the message back on this session, wherever the user is by now.
      const refused = isPromptRefusal(error, accepted);
      noteFailedSendSession(
        error,
        sessionId,
        accepted || (managedDraft && !refused)
          ? undefined
          : { projectId, taskId },
      );
      // `start` already persisted the session before this block began, so a
      // failure in the local setup under it cannot be answered by restoring the
      // draft the way a failed handshake is: that would leave a real session
      // behind a phantom draft row still pointing at it. Finish the commit
      // instead and let the failure surface on the chat the user is now on.
      // A refused pick comes from the send itself, after the session was selected:
      // the composer puts the message back there, so a user who left stays put.
      if (!managedDraft && projectId !== null && !refused) {
        const selectionStore = useWorkspaceSelectionStore.getState();
        if (taskId === null) {
          selectionStore.selectSessionBeforeTask(sessionId, projectId);
        } else {
          selectionStore.selectSession(sessionId, taskId, projectId);
        }
      }
      if (!managedDraft)
        useDraftSessionsStore.getState().removeCommitted([sessionId]);
      throw error;
    } finally {
      endDraftSend();
      if (managedDraft) {
        const fresh = await managed.refetch();
        const chat = fresh.data?.chats.find((c) => c.intentId === draftId);
        if (draftId && chat?.delivery === "accepted")
          useDraftSessionsStore.getState().remove(draftId);
        // Never carry a first-send choice into an acknowledged conversation.
        if (
          fresh.isSuccess &&
          chat?.delivery === "created" &&
          chat.sessionId === sessionId &&
          retryModel !== undefined
        )
          usePendingAgentStore
            .getState()
            .setPendingModel(
              pendingModelKey(
                { ...selection, sessionId },
                started.session.agentRef,
              ),
              retryModel,
            );
      }
      await Promise.all([
        sessionsQuery.refetch(),
        refreshWorkspaceReview(queryClient, workspaceId),
      ]);
    }
  };

  // Composer send. The transcript keeps the `@role` chip while the agent reads
  // the role's title, description, and persona content from `agentText`. The
  // user's own message must stay first in `agentText`: the backend records the
  // prompt as the user turn, so leading with the tokens is what lets history
  // re-render the skill/role chips after a restart.
  const sendOrStartSession = async (
    text: string,
    images: acp.ImageContent[] = [],
    skillPicks?: SkillPicks,
    files?: { summary: string; payload: string; userImageCount?: number },
  ) => {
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
      if (files) {
        if (!targetAgentCli) throw new Error("No Agent selected");
        await dispatchSend(
          [text, files.summary].filter(Boolean).join("\n\n"),
          [agentText ?? text, files.payload].filter(Boolean).join("\n\n"),
          images,
          skillPicks?.skills,
          text,
          images?.slice(0, files.userImageCount),
        );
        return;
      }
      await dispatchSend(text, agentText, images, skillPicks?.skills);
    } catch (error) {
      // Composer restores rejected sends into the editable field. An uncertain
      // first send belongs only in the read-only original, even after review.
      const intentId = managedDraft
        ? selection.draftId
        : original?.delivery === "created"
          ? original.intentId
          : null;
      if (intentId) {
        // A failed read retains stale "created" data. Retry only the status
        // lookup before restoring potentially delivered text to the composer.
        const status = await managed.refetch();
        const fresh = status.isError ? await managed.refetch() : status;
        const delivery = fresh.data?.chats.find(
          (chat) => chat.intentId === intentId,
        )?.delivery;
        if (delivery === "unknown" || delivery === "acknowledged") return;
      }
      throw error;
    }
  };

  /** Switches the workspace selection to a persisted session, resolving its task scope. */
  const navigateToSession = (target: Session) => {
    const selectionStore = useWorkspaceSelectionStore.getState();
    const workspace = workspaces.find((item) => item.id === target.workspaceId);
    if (managed.data?.chats.some((c) => c.workspaceId === target.workspaceId)) {
      selectionStore.selectSessionBeforeTask(target.id, null);
      return;
    }
    const projectId =
      workspace?.projectId ??
      tasks.find((t) => t.workspaceId === target.workspaceId)?.projectId ??
      (target.workspaceId === session?.workspaceId
        ? selection.projectId
        : null);
    if (projectId === null || projectId === undefined) return;
    const taskId =
      tasks.find((item) => item.workspaceId === target.workspaceId)?.id ?? null;
    if (taskId === null) {
      selectionStore.selectSessionBeforeTask(target.id, projectId);
    } else {
      selectionStore.selectSession(target.id, taskId, projectId);
    }
  };

  // A replacement is durable before loadSession finishes and the first send
  // starts. Neither automatic nor manual recovery may discard it in that gap.
  const [submittingEdits, setSubmittingEdits] = useState<ReadonlySet<string>>(
    () => new Set(),
  );
  const pendingEdits = session
    ? sessions.filter(
        (s) =>
          entryId(s) === entryId(session) &&
          unfinished(s) &&
          !submittingEdits.has(s.id),
      )
    : [];
  const recheckEdits = async () => {
    for (const item of pendingEdits) {
      await client.session
        .discardUnacceptedBranch({ sessionId: item.id })
        .catch(() => undefined);
    }
    await sessionsQuery.refetch().catch(() => undefined);
  };
  const lastChecked = useRef<string | null>(null);
  useEffect(() => {
    const id = session ? entryId(session) : null;
    if (lastChecked.current === id) return;
    lastChecked.current = id;
    if (pendingEdits.length && branchBusySessionId === null)
      void recheckEdits();
  });

  const handleSelectBranchSession = (targetId: string) => {
    const target = sessions.find((item) => item.id === targetId);
    if (!target) return;
    if (editingMessage && editingMessage.sessionId !== target.id) {
      setEditingMessage(null);
    }
    navigateToSession(target);
  };

  /** Checks workspace and post-fork tool-call risk asynchronously before branching. */
  const checkBranchRiskSafely = async (
    sessionId: string,
    cutoffSeq: number,
  ): Promise<CheckSessionBranchRiskResponse> => {
    try {
      return await client.session.checkBranchRisk({ sessionId, cutoffSeq });
    } catch {
      return {
        workspaceStatus: "unknown",
        hasToolsAfterFork: false,
        requiresConfirmation: true,
      };
    }
  };

  const cacheBranchSession = (
    created: Session,
    warnings: BranchSessionWarning[],
  ) => {
    queryClient.setQueryData<Session[]>(sessionKeys.sessions, (current) =>
      upsertById(current, created),
    );
    if (warnings.length > 0) {
      setBranchWarningsBySession((current) => ({
        ...current,
        [created.id]: warnings,
      }));
    }
  };

  /** Restores the original edit box when the backend confirms the new branch was unaccepted. */
  const restoreEdit = (draft: EditingMessageState) => {
    setEditingMessage((current) => restoreEditingMessage(current, draft));
  };

  const discardPreAcceptEdit = async (
    originalSession: Session,
    edit: NonNullable<PendingBranchAction["edit"]>,
    forkFromSeq: number,
    createdSessionId: string,
    errorMessage: string,
  ): Promise<boolean> => {
    let discarded: boolean;
    try {
      const result = await client.session.discardUnacceptedBranch({
        sessionId: createdSessionId,
      });
      discarded = result.discarded;
    } catch {
      discarded = false;
    }
    if (!discarded) return false;
    chatStore.getState().removeConversation(createdSessionId);
    queryClient.setQueryData<Session[]>(sessionKeys.sessions, (current) =>
      (current ?? []).filter((item) => item.id !== createdSessionId),
    );
    setBranchWarningsBySession((current) => {
      if (!(createdSessionId in current)) return current;
      const next = { ...current };
      delete next[createdSessionId];
      return next;
    });
    restoreEdit({
      sessionId: originalSession.id,
      turnId: edit.turnId,
      userMessageSeq: forkFromSeq,
      original: edit.original,
      text: edit.text,
      images: edit.images,
      error: errorMessage,
      submitting: false,
    });
    return true;
  };

  const executeBranchAction = async (action: PendingBranchAction) => {
    const ownerSessionId = action.session.id;
    let replacementId: string | undefined;
    const submittedEdit = action.edit;
    if (submittedEdit) {
      setEditingMessage((current) =>
        current?.sessionId === ownerSessionId &&
        current.turnId === submittedEdit.turnId
          ? { ...current, submitting: true, error: null }
          : current,
      );
    }
    setBranchBusySessionId(ownerSessionId);
    try {
      const roleExpansion = action.edit
        ? await expandPromptRoleTokens(
            action.edit.text,
            agentsQuery.data ?? [],
            resolveAgentContent,
          )
        : null;
      const response = await client.session.branch({
        sessionId: action.session.id,
        forkFromSeq: action.forkFromSeq,
        cutoffSeq: action.cutoffSeq,
        forkKind: action.kind,
        ...(action.edit
          ? {
              replacementPrompt: buildPromptBlocks(
                action.edit.text,
                action.edit.images,
              ),
            }
          : {}),
      });
      const created = response.session;
      if (action.edit) {
        const id = created.id;
        replacementId = id;
        setSubmittingEdits((ids) => new Set(ids).add(id));
      }
      cacheBranchSession(created, response.warnings);
      chatStore.getState().setConfigOptions(created.id, response.configOptions);

      if (action.kind === "after_turn" || !action.edit) {
        if (
          useWorkspaceSelectionStore.getState().selection.sessionId ===
          ownerSessionId
        ) {
          navigateToSession(created);
          setEditingMessage((current) =>
            current?.sessionId === ownerSessionId ? null : current,
          );
        }
        void chatStore
          .getState()
          .loadSession(created.id)
          .then(() => sessionsQuery.refetch())
          .catch(() => undefined);
        return;
      }

      const edit = action.edit;
      const agentText =
        roleExpansion === null
          ? undefined
          : `${edit.text.trim()}\n\n${roleExpansion}`;
      try {
        await chatStore.getState().loadSession(created.id);
      } catch {
        // Keep the persisted branch even if history replay reported a transient error.
      }
      let accepted = false;
      let editError: string | null = null;
      const onPromptAccepted = () => {
        if (accepted) return;
        accepted = true;
        cacheBranchSession({ ...created, editAccepted: true }, []);
        void sessionsQuery.refetch().catch(() => undefined);
        setEditingMessage((current) =>
          current &&
          current.sessionId === ownerSessionId &&
          current.turnId === edit.turnId
            ? null
            : current,
        );
        const selectionNow =
          useWorkspaceSelectionStore.getState().selection.sessionId;
        if (selectionNow === ownerSessionId || selectionNow === created.id) {
          navigateToSession(created);
        }
        setBranchBusySessionId((current) =>
          current === ownerSessionId ? null : current,
        );
      };
      try {
        await chatStore.getState().sendMessage({
          oraSessionId: created.id,
          text: edit.text,
          agentText,
          images: edit.images,
          onPromptAccepted,
        });
      } catch (error) {
        if (!accepted) {
          editError = describeChatError(error, t);
        }
      } finally {
        await sessionsQuery.refetch().catch(() => undefined);
      }
      if (!accepted) {
        const message = editError ?? t("chat.branch.editCancelledHint");
        const discarded = await discardPreAcceptEdit(
          action.session,
          edit,
          action.cutoffSeq,
          created.id,
          message,
        );
        if (!discarded) {
          // Keep uncertain edits out of the active path until acceptance is known.
          restoreEdit({
            sessionId: ownerSessionId,
            turnId: edit.turnId,
            userMessageSeq: action.cutoffSeq,
            original: edit.original,
            text: edit.text,
            images: edit.images,
            error: message,
            submitting: false,
          });
        }
      }
    } catch (error) {
      const message = describeChatError(error, t);
      if (action.edit) {
        restoreEdit({
          sessionId: action.session.id,
          turnId: action.edit.turnId,
          userMessageSeq: action.cutoffSeq,
          original: action.edit.original,
          text: action.edit.text,
          images: action.edit.images,
          error: message,
          submitting: false,
        });
      } else {
        toast.error(message);
      }
    } finally {
      const id = replacementId;
      if (id) {
        setSubmittingEdits((ids) => {
          const next = new Set(ids);
          next.delete(id);
          return next;
        });
      }
      setBranchBusySessionId((current) =>
        current === ownerSessionId ? null : current,
      );
    }
  };

  /**
   * Reloads session history and returns the matching turn only when it can be uniquely
   * confirmed; reload failure, shifted turns, or ambiguous anchors conservatively return
   * undefined instead of falling back to the last turn or trusting array position alone.
   */
  const reloadTurnByIndex = async (
    sessionId: string,
    turnId: string,
  ): Promise<ChatTurn | undefined> => {
    const before = chatStore.getState().conversations[sessionId]?.turns ?? [];
    const index = before.findIndex((item) => item.id === turnId);
    if (index < 0) return undefined;
    const target = before[index];
    if (target === undefined) return undefined;
    try {
      await chatStore.getState().loadSession(sessionId);
    } catch {
      return undefined;
    }
    const after = chatStore.getState().conversations[sessionId]?.turns ?? [];
    const candidate = after[index];
    if (candidate === undefined) return undefined;
    if (candidate.userMessage.content !== target.userMessage.content) {
      return undefined;
    }
    if (
      target.userMessageSeq !== undefined &&
      candidate.userMessageSeq !== target.userMessageSeq
    ) {
      return undefined;
    }
    if (
      target.turnEndedSeq !== undefined &&
      candidate.turnEndedSeq !== target.turnEndedSeq
    ) {
      return undefined;
    }
    const anchorsOf = (turn: ChatTurn): number[] =>
      [turn.userMessageSeq, turn.turnEndedSeq].filter(
        (seq): seq is number => seq !== undefined,
      );
    const candidateAnchors = anchorsOf(candidate);
    if (candidateAnchors.length === 0) return undefined;
    const hasAnchorConflict = before.some(
      (item, itemIndex) =>
        itemIndex !== index &&
        anchorsOf(item).some((seq) => candidateAnchors.includes(seq)),
    );
    if (hasAnchorConflict) return undefined;
    const previous = before[index - 1];
    if (previous !== undefined) {
      const previousAnchor = previous.turnEndedSeq ?? previous.userMessageSeq;
      if (previousAnchor !== undefined) {
        const reloadedPrevious = after[index - 1];
        if (
          reloadedPrevious === undefined ||
          !anchorsOf(reloadedPrevious).includes(previousAnchor)
        ) {
          return undefined;
        }
      }
    }
    return candidate;
  };

  const handleBranchAfterTurn = async (turn: ChatTurn) => {
    if (!session || branchBusySessionId === session.id) return;
    let cutoffSeq: number;
    if (turn.turnEndedSeq !== undefined) {
      cutoffSeq = turn.turnEndedSeq + 1;
    } else {
      const reloaded = await reloadTurnByIndex(session.id, turn.id);
      if (!reloaded || reloaded.turnEndedSeq === undefined) {
        toast.error(t("chat.branch.branchAnchorUnavailable"));
        return;
      }
      cutoffSeq = reloaded.turnEndedSeq + 1;
    }
    const forkFromSeq = resolveForkAnchor(session, [], cutoffSeq, "after_turn");
    setBranchBusySessionId(session.id);
    try {
      const risk = await checkBranchRiskSafely(session.id, cutoffSeq);
      if (risk.requiresConfirmation) {
        setPendingBranchAction({
          kind: "after_turn",
          session,
          forkFromSeq,
          cutoffSeq,
          risk,
        });
        return;
      }
      await executeBranchAction({
        kind: "after_turn",
        session,
        forkFromSeq,
        cutoffSeq,
        risk,
      });
    } finally {
      setBranchBusySessionId((current) =>
        current === session.id ? null : current,
      );
    }
  };

  const handleSubmitEdit = async (text: string, images: acp.ImageContent[]) => {
    if (!session || !editingMessage || branchBusySessionId === session.id) {
      return;
    }
    if (editingMessage.sessionId !== session.id) return;
    const edit = {
      turnId: editingMessage.turnId,
      original: editingMessage.original,
      text,
      images,
    };
    const cutoffSeq = editingMessage.userMessageSeq;
    const forkFromSeq = resolveForkAnchor(
      session,
      chatStore.getState().conversations[session.id]?.turns ?? [],
      cutoffSeq,
      "edit",
    );
    setEditingMessage((current) =>
      current
        ? { ...current, text, images, submitting: true, error: null }
        : current,
    );
    setBranchBusySessionId(session.id);
    try {
      const risk = await checkBranchRiskSafely(session.id, cutoffSeq);
      if (risk.requiresConfirmation) {
        setPendingBranchAction({
          kind: "edit",
          session,
          forkFromSeq,
          cutoffSeq,
          risk,
          edit,
        });
        setEditingMessage((current) =>
          current ? { ...current, submitting: false } : current,
        );
        return;
      }
      await executeBranchAction({
        kind: "edit",
        session,
        forkFromSeq,
        cutoffSeq,
        risk,
        edit,
      });
    } finally {
      setBranchBusySessionId((current) =>
        current === session.id ? null : current,
      );
    }
  };

  const handleStartEdit = async (turn: ChatTurn) => {
    if (!session || branchBusySessionId === session.id) return;
    let targetTurn = turn;
    let resolvedUserMessageSeq = turn.userMessageSeq;
    if (resolvedUserMessageSeq === undefined) {
      const reloaded = await reloadTurnByIndex(session.id, turn.id);
      if (!reloaded || reloaded.userMessageSeq === undefined) {
        toast.error(t("chat.branch.editAnchorUnavailable"));
        return;
      }
      targetTurn = reloaded;
      resolvedUserMessageSeq = reloaded.userMessageSeq;
    }
    if (resolvedUserMessageSeq === undefined) return;
    if (
      useWorkspaceSelectionStore.getState().selection.sessionId !== session.id
    ) {
      return;
    }
    setEditingMessage({
      sessionId: session.id,
      turnId: targetTurn.id,
      userMessageSeq: resolvedUserMessageSeq,
      original: targetTurn.userMessage,
      text: targetTurn.userMessage.content,
      images: extractUserImages(targetTurn.userMessage),
      error: null,
      submitting: false,
    });
  };

  // Scheduled Task definition management owns the main pane while it is open.
  if (scheduledTasksOpen) {
    return <ScheduledTaskManager />;
  }

  // The read-only native session browser owns the main pane while it is open.
  if (nativeSessionsOpen) {
    return <NativeSessionsPane />;
  }

  // Graph workflow definition editor owns the main pane while it is open.
  if (workflowEditorOpen) {
    return (
      <WorkflowSurfaceBoundary
        scopeId="editor"
        recoveryRevision={workflowEditorRecovery.revision}
        onRenderFailure={workflowEditorRecovery.onRenderFailure}
        onClose={() => useUiStore.getState().setWorkflowEditorOpen(false)}
      >
        <WorkflowEditor />
      </WorkflowSurfaceBoundary>
    );
  }

  // Graph workflow runs own a dedicated workspace branch (D2), not the chat layout.
  if (selection.workflowRunId !== null) {
    return (
      <WorkflowSurfaceBoundary
        scopeId={selection.workflowRunId}
        onClose={() =>
          useWorkspaceSelectionStore
            .getState()
            .clearWorkflowRunSelection(selection.projectId ?? "")
        }
      >
        <WorkflowRunWorkspace runId={selection.workflowRunId} />
      </WorkflowSurfaceBoundary>
    );
  }

  // Anything short of a persisted selected session is a new or optimistic chat.
  const chatIsOpen =
    session === undefined || project !== undefined || managedChat !== undefined;

  if (chatIsOpen) {
    const setupsForSession =
      selection.sessionId === null
        ? []
        : (sessionSetups[selection.sessionId] ?? []);
    return (
      <main
        id="main-content"
        className="relative flex min-h-0 min-w-0 flex-1 flex-col bg-background"
      >
        <div className="flex h-14 shrink-0 items-center gap-2 px-3 sm:px-4">
          {sidebarCollapsed && (
            <Button
              variant="ghost"
              size="icon"
              onClick={() => setSidebarCollapsed(false)}
              aria-label={t("sidebar.expand")}
            >
              <IconLayoutSidebarLeftExpand />
            </Button>
          )}
          <DragRegion>
            {session && (
              <div className="min-w-0">
                <p className="truncate text-sm font-medium tracking-[-0.01em]">
                  {sessions.find((item) => item.id === entryId(session))
                    ?.manualTitle ??
                    session.title ??
                    (session.forkKind === "after_turn" &&
                    session.forkTurn &&
                    !session.editAccepted
                      ? t("chat.branch.fromTurn", { turn: session.forkTurn })
                      : t("sidebar.newSession"))}
                </p>
                {project && task && (
                  <p className="truncate text-[11px] text-muted-foreground">
                    {project.name} / {task.title}
                  </p>
                )}
              </div>
            )}
          </DragRegion>
          {sidebarCollapsed && <ManagedPendingButton />}
          <SessionUsageSlot sessionId={selection.sessionId} />
          <MachineBadge workspaceId={selectedWorkspaceId} />
          <LocationActionsButton workspaceId={selectedWorkspaceId} />
          <SurfaceLauncher />
          <WindowControls />
        </div>
        <SessionAgentBanner session={session} />
        <SessionMcpHealthBanner session={session} />
        <WorkspaceDirectoryBanner missingPath={missingDirectory} />
        {remote?.connection !== undefined && (
          <ServerStatus
            connection={remote.connection}
            detail={t("remoteProject.banner.detail")}
            className="mx-3 mb-2 sm:mx-4"
          />
        )}
        {targetAgentCli === null && managedDraft && (
          <Button
            variant="ghost"
            className="self-center"
            onClick={() => useUiStore.getState().openSettingsAt("plugins")}
          >
            {t("managed.setup")}
          </Button>
        )}
        {missingImages && contentDraftId && (
          <p role="alert">
            {t("managed.missing")}
            <Button
              variant="ghost"
              onClick={() =>
                useDraftSessionsStore
                  .getState()
                  .updateContent(contentDraftId, { images: [] })
              }
            >
              {t("managed.remove")}
            </Button>
          </p>
        )}
        {sendBlock && !missingImages && (
          <p
            role="status"
            className="flex flex-wrap items-center gap-2 px-4 text-sm"
          >
            {sendBlock}
            {defaultAvailable && !modelConfirmed && modelReview && session && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => {
                  usePendingAgentStore
                    .getState()
                    .clearPendingModel(
                      pendingModelKey(selection, session.agentRef),
                    );
                  setDefaultFor(modelReview.id);
                }}
              >
                {t("managed.useDefault")}
              </Button>
            )}
            {needsReview && session && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={acknowledge.isPending}
                onClick={() =>
                  acknowledge.mutate({
                    intentId: original.intentId,
                    sessionId: session.id,
                  })
                }
              >
                {t("managed.acknowledge")}
              </Button>
            )}
          </p>
        )}
        {unknownText && (
          <details className="mx-4 text-sm">
            <summary className="cursor-pointer">
              {t("managed.sentText")}
            </summary>
            <pre
              data-selectable
              className="max-h-32 overflow-auto whitespace-pre-wrap break-all"
            >
              {unknownText}
            </pre>
          </details>
        )}
        {managedChat && (
          <ManagedDirectory
            key={managedChat.workspaceId + managedChat.identity}
            info={managedChat}
            sessions={sessions.filter(
              (s) => s.workspaceId === managedChat.workspaceId,
            )}
          />
        )}
        <SessionHistoryNotices session={session} />
        <WorkspaceReviewLayout
          context={reviewContext}
          onServer={remote !== null}
          renderTasks={
            remote === null
              ? undefined
              : ({ toolbar, onLocate }) => (
                  <BackgroundTasksPanel
                    key={selection.sessionId}
                    sessionId={selection.sessionId}
                    remote={remote}
                    toolbar={toolbar}
                    onLocate={onLocate}
                  />
                )
          }
        >
          <WorkspaceChatPane
            sessionId={selection.sessionId}
            managed={!!managedChat || managedDraft}
            managedIdentity={
              managedChat?.identity ??
              (selection.projectId === null ? null : undefined)
            }
            managedPermissions={
              managedChat
                ? managed.data?.permissions
                    .filter((p) => p.sessionId === session?.id)
                    .map((p) => p.request)
                : undefined
            }
            session={session}
            taskId={task?.id}
            projectId={project?.id}
            workspaceId={selectedWorkspaceId}
            userName={userName}
            pendingTurn={pendingTurn}
            pendingSetup={
              pendingTurn !== null ? (pendingSend?.setup ?? null) : null
            }
            sessionSetups={setupsForSession}
            skills={skillsQuery.data ?? []}
            roles={agentsQuery.data ?? []}
            targetAgentCli={targetAgentCli}
            intentModel={intentModel}
            prepareQueue={
              session ? () => prepareBoundSend(session).prepare : undefined
            }
            projectSelected={
              managedDraft || managedChat !== undefined || project !== undefined
            }
            managedDraft={managedDraft}
            sendBlock={sendBlock}
            missingDirectory={missingDirectory}
            remote={remote}
            targetAgentReadiness={targetAgentReadiness}
            showContextBar={
              selection.projectId !== null && pendingTurn === null
            }
            onSend={sendOrStartSession}
            // A pending send has no session to stop — abandoning it before its
            // handshake resolves is what stops it.
            // Otherwise the selected id, not session.id: during the optimistic
            // startup the real session does not exist yet but the draft key is
            // already live.
            onStop={() => {
              if (pendingTurn !== null) {
                pendingSendToken.current.delete(surface);
                setPendingSend(null);
                return;
              }
              const { sessionId } = selection;
              if (remote !== null && sessionId !== null)
                void stopRemoteTurn(client, chatStore, sessionId).catch(
                  (error: unknown) =>
                    showContractError(error, t("chat.remoteStop.failed")),
                );
              else chatStore.getState().stopGeneration(sessionId ?? "");
            }}
            onRespondToPermission={(permissionRequestId, optionId) => {
              if (session) {
                void chatStore
                  .getState()
                  .respondToPermission(
                    session.id,
                    permissionRequestId,
                    optionId,
                  )
                  .finally(() =>
                    queryClient.invalidateQueries({ queryKey: managedChatKey }),
                  )
                  .catch(() => undefined);
              }
            }}
            pendingEdits={pendingEdits.length}
            onCheckEdits={() => void recheckEdits()}
            sessions={sessions}
            onSelectSession={handleSelectBranchSession}
            branchWarnings={
              session ? branchWarningsBySession[session.id] : undefined
            }
            onDismissBranchWarnings={() => {
              if (!session) return;
              setBranchWarningsBySession((current) => {
                if (!(session.id in current)) return current;
                const next = { ...current };
                delete next[session.id];
                return next;
              });
            }}
            editingTurnId={
              editingMessage &&
              session &&
              editingMessage.sessionId === session.id
                ? editingMessage.turnId
                : null
            }
            editingInitialText={
              editingMessage &&
              session &&
              editingMessage.sessionId === session.id
                ? editingMessage.text
                : undefined
            }
            editingInitialImages={
              editingMessage &&
              session &&
              editingMessage.sessionId === session.id
                ? editingMessage.images
                : undefined
            }
            editingError={
              editingMessage &&
              session &&
              editingMessage.sessionId === session.id
                ? editingMessage.error
                : null
            }
            editingDisabled={
              (session !== undefined && branchBusySessionId === session.id) ||
              (editingMessage?.submitting === true &&
                editingMessage.sessionId === session?.id)
            }
            onStartEdit={
              session ? (turn) => void handleStartEdit(turn) : undefined
            }
            onCancelEdit={() => setEditingMessage(null)}
            onSubmitEdit={(text, images) => void handleSubmitEdit(text, images)}
            onBranchAfterTurn={(turn) => void handleBranchAfterTurn(turn)}
          />
        </WorkspaceReviewLayout>
        <BranchRiskDialog
          open={pendingBranchAction !== null}
          editing={pendingBranchAction?.kind === "edit"}
          risk={pendingBranchAction?.risk ?? null}
          onConfirm={() => {
            const action = pendingBranchAction;
            setPendingBranchAction(null);
            if (action) void executeBranchAction(action);
          }}
          onCancel={() => setPendingBranchAction(null)}
        />
      </main>
    );
  }

  return (
    <main
      id="main-content"
      className="flex min-h-0 min-w-0 flex-1 flex-col bg-background"
    >
      <header className="flex h-14 items-center border-b border-border px-3">
        {sidebarCollapsed && (
          <Button
            variant="ghost"
            size="icon"
            onClick={() => setSidebarCollapsed(false)}
            aria-label={t("sidebar.expand")}
          >
            <IconLayoutSidebarLeftExpand />
          </Button>
        )}
        <DragRegion>
          <span className="text-[13px] font-medium text-muted-foreground">
            {t("workspace.overview")}
          </span>
        </DragRegion>
        <MachineBadge workspaceId={selectedWorkspaceId} />
        <LocationActionsButton workspaceId={selectedWorkspaceId} />
        <SurfaceLauncher />
        <WindowControls />
      </header>
      <WorkspaceReviewLayout context={reviewContext} onServer={remote !== null}>
        <div className="flex min-h-0 flex-1 items-center justify-center p-6">
          <section className="w-full max-w-xl">
            <div className="mb-6 flex size-11 items-center justify-center rounded-lg border border-border bg-muted">
              {task ? (
                <IconGitBranch className="size-5 text-sky-600" />
              ) : (
                <IconFolder className="size-5 text-amber-600" />
              )}
            </div>
            <h1 className="text-xl font-semibold">
              {task?.title ??
                overviewProject?.name ??
                t("workspace.defaultTitle")}
            </h1>
            <p className="mt-2 max-w-md text-sm leading-6 text-muted-foreground">
              {task
                ? t("workspace.taskHint")
                : overviewProject
                  ? t("workspace.projectHint")
                  : t("workspace.emptyHint")}
            </p>
            {(overviewProject || task) && (
              <div className="mt-6 grid gap-px overflow-hidden rounded-md border border-border bg-border sm:grid-cols-2">
                <div className="bg-background p-4">
                  <div className="flex items-center gap-2 text-xs text-muted-foreground">
                    <IconBrandGit className="size-4" />
                    {t("workspace.repository")}
                  </div>
                  <p className="mt-2 truncate text-sm font-medium">
                    {workspaceRoot ?? overviewProject?.name}
                  </p>
                </div>
                <div className="bg-background p-4">
                  <div className="flex items-center gap-2 text-xs text-muted-foreground">
                    <IconPlayerPlay className="size-4" />
                    {t("workspace.agentSessions")}
                  </div>
                  <p className="mt-2 text-sm font-medium">
                    {task
                      ? t("workspace.sessionCount", {
                          count: sessions.filter(
                            (item) => item.workspaceId === task.workspaceId,
                          ).length,
                        })
                      : t("workspace.worktreeCount", {
                          count: tasks.filter(
                            (item) => item.projectId === overviewProject?.id,
                          ).length,
                        })}
                  </p>
                </div>
              </div>
            )}
          </section>
        </div>
      </WorkspaceReviewLayout>
    </main>
  );
}

import { useEffect, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { ChatStore, ChatToolCall, SessionConversation } from "@ora/chat";
import type { Session } from "@ora/contracts";
import { refreshWorkspaceReview } from "../data/workspace-review";

const DIFF_REFRESH_DEBOUNCE_MS = 400;

interface ConversationDiffSnapshot {
  completedFileChanges: Set<string>;
  isResponding: boolean;
}

/** Minimal session identity needed to invalidate a workspace's diff when its chat changes files. */
export type WorkspaceDiffLiveSyncSession = Pick<Session, "id" | "workspaceId">;

/**
 * Invalidates workspace diff snapshots and staging status after each completed file-change item and
 * once more when its turn ends. Applies to any session's workspace checkout — an
 * isolated task worktree or a project's main checkout alike.
 */
export function useWorkspaceDiffLiveSync(
  chatStore: ChatStore,
  sessions: readonly WorkspaceDiffLiveSyncSession[],
): void {
  const queryClient = useQueryClient();
  const workspaceIdBySessionRef = useRef<Map<string, string>>(new Map());
  const snapshotsRef = useRef<Map<string, ConversationDiffSnapshot>>(new Map());

  // Keep session-to-workspace mapping up to date without tearing down the
  // chatStore subscription or cancelling pending debounced refreshes.
  useEffect(() => {
    const nextWorkspaceIdBySession = new Map<string, string>();
    const conversations = chatStore.getState().conversations;

    for (const session of sessions) {
      nextWorkspaceIdBySession.set(session.id, session.workspaceId);
      if (!snapshotsRef.current.has(session.id)) {
        const conversation = conversations[session.id];
        if (conversation !== undefined) {
          snapshotsRef.current.set(
            session.id,
            conversationDiffSnapshot(conversation),
          );
        }
      }
    }

    workspaceIdBySessionRef.current = nextWorkspaceIdBySession;
  }, [chatStore, sessions]);

  useEffect(() => {
    const snapshots = new Map<string, ConversationDiffSnapshot>();
    const pendingWorkspaceIds = new Set<string>();
    let refreshTimer: ReturnType<typeof setTimeout> | null = null;

    for (const [sessionId, conversation] of Object.entries(
      chatStore.getState().conversations,
    )) {
      snapshots.set(sessionId, conversationDiffSnapshot(conversation));
    }
    snapshotsRef.current = snapshots;

    // A short debounce collapses agents that finish several file edits back-to-back
    // into one Git diff computation while retaining operation-level feedback.
    const scheduleRefresh = (workspaceId: string) => {
      pendingWorkspaceIds.add(workspaceId);
      if (refreshTimer !== null) clearTimeout(refreshTimer);
      refreshTimer = setTimeout(() => {
        refreshTimer = null;
        const workspaceIds = [...pendingWorkspaceIds];
        pendingWorkspaceIds.clear();
        for (const pendingWorkspaceId of workspaceIds) {
          void refreshWorkspaceReview(queryClient, pendingWorkspaceId);
        }
      }, DIFF_REFRESH_DEBOUNCE_MS);
    };

    const unsubscribe = chatStore.subscribe((state) => {
      for (const [sessionId, workspaceId] of workspaceIdBySessionRef.current) {
        const conversation = state.conversations[sessionId];
        if (conversation === undefined) continue;

        const previous = snapshots.get(sessionId);
        const next = conversationDiffSnapshot(conversation);
        snapshots.set(sessionId, next);
        if (previous === undefined) continue;

        const completedFileChange = [...next.completedFileChanges].some(
          (toolCallId) => !previous.completedFileChanges.has(toolCallId),
        );
        const turnCompleted = previous.isResponding && !next.isResponding;

        // Replayed history may introduce old completed tools in one batch. Only a
        // live turn can promote a newly observed tool into a diff refresh event.
        if (
          (completedFileChange &&
            (previous.isResponding || next.isResponding)) ||
          turnCompleted
        ) {
          scheduleRefresh(workspaceId);
        }
      }
    });

    return () => {
      unsubscribe();
      if (refreshTimer !== null) clearTimeout(refreshTimer);
      pendingWorkspaceIds.clear();
    };
  }, [chatStore, queryClient]);
}

/** Captures only the lifecycle facts that can advance the aggregate workspace diff. */
function conversationDiffSnapshot(
  conversation: SessionConversation,
): ConversationDiffSnapshot {
  return {
    completedFileChanges: new Set(
      conversation.turns.flatMap((turn) =>
        turn.items
          .filter(
            (item): item is ChatToolCall =>
              item.kind === "toolCall" &&
              item.status === "completed" &&
              isFileChange(item),
          )
          .map((item) => `${turn.id}:${item.id}`),
      ),
    ),
    isResponding: conversation.isResponding,
  };
}

/** Recognizes ACP file-change items without depending on agent-specific tool titles. */
function isFileChange(toolCall: ChatToolCall): boolean {
  return (
    toolCall.toolKind === "edit" ||
    toolCall.toolKind === "delete" ||
    toolCall.toolKind === "move" ||
    toolCall.content.some((content) => content.type === "diff")
  );
}

import { useEffect, useRef } from "react";
import type { Session, Workspace, Task } from "@ora/contracts";
import { useDraftSessionsStore } from "../stores/draft-sessions-store";
import {
  pendingModelKey,
  usePendingAgentStore,
} from "../stores/pending-agent-store";
import { useWorkspaceSelectionStore } from "../stores/workspace-selection-store";
import { startSessionDraft } from "../session-drafts";
import { useManagedChats } from "./use-managed-chats";

const key = "ora.chat-target.v2";
function previous(): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

/** Only restore a target after its actual owner is known. Never use the most recent project. */
export function useManagedSelection(
  sessions: Session[] | undefined,
  workspaces: Workspace[],
  tasks: Task[],
  pending: boolean,
) {
  const result = useManagedChats(true);
  const selection = useWorkspaceSelectionStore((s) => s.selection);
  const initialized = useRef(false);
  useEffect(() => {
    const store = useWorkspaceSelectionStore.getState();
    if (store.selection !== selection) return;
    if (!initialized.current) {
      if (
        !selection.sessionId &&
        !selection.draftId &&
        !selection.projectId &&
        !selection.workflowRunId
      ) {
        const last = previous();
        if (last?.startsWith("draft:")) {
          const draft = useDraftSessionsStore
            .getState()
            .drafts.find((d) => "draft:" + d.id === last);
          if (draft) {
            initialized.current = true;
            store.selectDraft(draft.id, draft.taskId, draft.projectId);
            return;
          }
        }
        if (last?.startsWith("session:")) {
          if (pending || result.isPending) return;
          const session = sessions?.find((s) => "session:" + s.id === last);
          if (session) {
            const created = result.data?.chats.find(
              (c) => c.sessionId === session.id && c.delivery === "created",
            );
            const draft = useDraftSessionsStore
              .getState()
              .drafts.find(
                (d) => d.projectId === null && d.id === created?.intentId,
              );
            if (draft && draft.modelReviewSessionId !== session.id) {
              initialized.current = true;
              store.selectDraft(draft.id, null, null);
              return;
            }
            const workspace = workspaces.find(
              (w) => w.id === session.workspaceId,
            );
            const task = tasks.find(
              (t) => t.workspaceId === session.workspaceId,
            );
            if (workspace && task) {
              initialized.current = true;
              store.selectSession(session.id, task.id, workspace.projectId);
              return;
            }
            if (
              workspace?.kind === "main" ||
              result.data?.chats.some(
                (c) => c.workspaceId === session.workspaceId,
              )
            ) {
              initialized.current = true;
              store.selectSessionBeforeTask(
                session.id,
                workspace?.projectId ?? null,
              );
              return;
            }
          }
        }
      }
      initialized.current = true;
    }
    if (
      !selection.sessionId &&
      !selection.draftId &&
      !selection.projectId &&
      !selection.workflowRunId
    ) {
      startSessionDraft({ projectId: null, taskId: null });
      return;
    }
    try {
      if (selection.sessionId)
        localStorage.setItem(key, "session:" + selection.sessionId);
      else if (selection.draftId)
        localStorage.setItem(key, "draft:" + selection.draftId);
    } catch {
      /* Persistence can be unavailable. First send separately verifies its intent. */
    }
  }, [
    selection,
    sessions,
    result.data,
    result.isPending,
    workspaces,
    tasks,
    pending,
  ]);
  useEffect(() => {
    if (!result.data || !sessions) return;
    for (const chat of result.data.chats) {
      const drafts = useDraftSessionsStore.getState();
      const draft = drafts.drafts.find(
        (d) => d.id === chat.intentId && d.projectId === null,
      );
      if (chat.delivery === "deleted" && draft && !draft.sendInFlight) {
        drafts.remove(draft.id);
        if (
          useWorkspaceSelectionStore.getState().selection.draftId === draft.id
        )
          useWorkspaceSelectionStore.getState().clearSelection();
        continue;
      }
      if (
        !draft ||
        draft.sendInFlight ||
        !chat.sessionId ||
        !sessions.some((s) => s.id === chat.sessionId)
      )
        continue;
      // Acknowledging an uncertain delivery only unlocks new messages. Keep
      // the original input available to inspect, never as a sendable draft.
      if (
        chat.delivery !== "accepted" &&
        chat.delivery !== "unknown" &&
        chat.delivery !== "acknowledged" &&
        !(
          chat.delivery === "created" &&
          draft.modelReviewSessionId === chat.sessionId
        )
      )
        continue;
      const store = useWorkspaceSelectionStore.getState();
      if (store.selection.draftId === draft.id)
        store.selectSessionBeforeTask(chat.sessionId, null);
      if (chat.delivery === "accepted") drafts.remove(draft.id);
      else if (draft.modelReviewSessionId && chat.delivery !== "created") {
        // A delayed status refresh must retire the same first-send choice
        // as an immediate failure response, even after navigating away.
        const session = sessions.find(
          (s) => s.id === draft.modelReviewSessionId,
        );
        if (session && session.id === chat.sessionId)
          usePendingAgentStore
            .getState()
            .clearPendingModel(
              pendingModelKey(
                { projectId: null, taskId: null, sessionId: session.id },
                session.agentRef,
              ),
            );
        drafts.requireModelChoice(draft.id, undefined);
      }
    }
  }, [result.data, sessions, selection.draftId]);
  return result;
}

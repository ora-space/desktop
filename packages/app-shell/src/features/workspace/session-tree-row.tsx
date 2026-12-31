import { useSessions } from "../../state/hooks/use-sessions";
import { entryId, unfinished } from "../chat/entry-versions";
import { InteractionRequiredIcon } from "./interaction-required-icon";
import { memo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useStore } from "zustand";
import {
  Button,
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
  Input,
  toast,
} from "@ora/ui";
import {
  IconArchive,
  IconChevronRight,
  IconMessageCircle,
  IconPencil,
  IconTrash,
} from "@tabler/icons-react";
import { AgentActivityDots } from "../../components/agent-activity-dots";
import { useChatStore } from "../../chat-store-context";
import { useRenameSession } from "../../state/hooks/use-workspace-mutations";
import { useUiStore } from "../../state/stores/ui-store";
import { useUnreadSessionsStore } from "../../state/stores/unread-sessions-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { SessionInformationDialog } from "../chat/session-information";
import { TreeRowOverflowTooltip } from "./tree-row-overflow-tooltip";
import { useInlineTreeRename } from "./use-inline-tree-rename";

interface SessionTreeRowProps {
  sessionId: string;
  taskId: string | null;
  projectId: string | null;
  title: string;
  depth: number;
  nested: boolean;
  branches?: {
    count: number;
    open: boolean;
    forced: boolean;
    toggle: () => void;
  };
  /** Worktree rows delete the session; every direct Workspace row deletes only the session. */
  deleteAs: "session" | "task";
  /** Optional short version/branch badge shown after the title. */
  badge?: string;
}

/**
 * One session row with hover archive stub, right-click actions, and inline rename.
 *
 * Activity/unread/selection are read here so chat tokens never re-render the rest of
 * the tree. The trigger is a `div` (via `render`) so WebKit/Tauri deliver `contextmenu`.
 * Archive is a placeholder until persistence ships.
 */
export const SessionTreeRow = memo(function SessionTreeRow({
  sessionId,
  taskId,
  projectId,
  title,
  depth,
  deleteAs,
  badge,
  nested,
  branches,
}: SessionTreeRowProps) {
  const { t } = useTranslation();
  const [informationOpen, setInformationOpen] = useState(false);
  const renameSession = useRenameSession();
  const selectSession = useWorkspaceSelectionStore((s) => s.selectSession);
  const setDeleteTarget = useUiStore((s) => s.setDeleteTarget);
  const active = useWorkspaceSelectionStore(
    (s) => s.selection.sessionId === sessionId,
  );
  const sessions = useSessions().data ?? [];
  const current = sessions.find((s) => s.id === sessionId);
  const members = current
    ? sessions.filter((s) => entryId(s) === entryId(current))
    : [];
  const ids = members.length ? members.map((s) => s.id) : [sessionId];
  const branchNumber = members.find((s) => s.branchNumber)?.branchNumber;
  const unread = useUnreadSessionsStore((s) =>
    ids.some((id) => s.unread.has(id)),
  );
  const chatStore = useChatStore();
  const permissionRequired = useStore(chatStore, (s) =>
    ids.some((id) => Boolean(s.conversations[id]?.pendingPermissions.length)),
  );
  const isResponding = useStore(chatStore, (s) =>
    ids.some(
      (id) =>
        s.conversations[id]?.isResponding && !s.conversations[id]?.isLoading,
    ),
  );
  const {
    renaming,
    draft,
    setDraft,
    inputRef,
    restoreMenuFocus,
    beginRename,
    onInputKeyDown,
    onInputBlur,
    maxLength,
  } = useInlineTreeRename({
    value: title,
    onCommit: (next) => renameSession.mutateAsync({ sessionId, title: next }),
  });

  /** Selects this session without depending on a parent callback identity. */
  function handleSelect() {
    if (taskId === null) {
      useWorkspaceSelectionStore
        .getState()
        .selectSessionBeforeTask(sessionId, projectId);
      return;
    }
    if (projectId !== null) selectSession(sessionId, taskId, projectId);
  }

  /** Opens the existing delete confirmation, using the visible session title. */
  function handleDelete() {
    if (deleteAs === "task") {
      if (taskId === null) return;
      setDeleteTarget({
        kind: "task",
        id: taskId,
        name: title,
        sessionIds: [sessionId],
      });
      return;
    }
    if (!members.length) return;
    setDeleteTarget({
      kind: "session",
      id: sessionId,
      name: title,
      versions: members.map((s) => [s.id, s.editAccepted ?? false]),
      pending: members.filter(unfinished).length,
    });
  }

  /** Archive persistence is not shipped; keep the control visible with feedback. */
  function handleArchive() {
    toast(t("sidebar.archiveSoon"));
  }

  const icon = permissionRequired ? (
    <InteractionRequiredIcon />
  ) : isResponding ? (
    <AgentActivityDots
      label={t("common.running")}
      className="text-muted-foreground"
    />
  ) : unread ? (
    <UnreadDot label={t("sidebar.unread")} />
  ) : (
    <IconMessageCircle
      className="size-4 text-muted-foreground"
      aria-label={
        deleteAs === "task" ? t("sidebar.directChatTask") : t("sidebar.session")
      }
    />
  );

  // Reserve the disclosure column even for leaves and while renaming.
  const disclosureLeft = 8 + depth * 18;
  const iconLeft = disclosureLeft + 18;
  return (
    <>
      {informationOpen && (
        <SessionInformationDialog
          sessionId={sessionId}
          onClose={() => setInformationOpen(false)}
        />
      )}
      <ContextMenu>
        <ContextMenuTrigger
          render={
            <div
              className={`group/tree relative flex h-9 items-center rounded-md transition-colors ${
                active
                  ? "bg-sidebar-accent text-sidebar-accent-foreground"
                  : "hover:bg-sidebar-accent/70"
              }`}
              onContextMenu={(event) => event.preventDefault()}
            />
          }
        >
          {nested && (
            <span
              aria-hidden="true"
              className="pointer-events-none absolute h-9 w-1.5 border-l border-border after:absolute after:top-1/2 after:w-full after:border-t after:border-border"
              style={{ left: disclosureLeft - 9, width: branches ? 6 : 22 }}
            />
          )}
          {!renaming && branches && (
            <button
              type="button"
              aria-expanded={branches.open}
              aria-disabled={branches.forced || undefined}
              aria-label={t(
                branches.open
                  ? "sidebar.collapseBranches"
                  : "sidebar.expandBranches",
                { title },
              )}
              onClick={() => {
                if (!branches.forced) branches.toggle();
              }}
              style={{ marginLeft: disclosureLeft }}
              className="flex h-7 w-[18px] shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-sidebar-accent focus-visible:ring-2 focus-visible:ring-ring"
            >
              <IconChevronRight
                aria-hidden="true"
                className={branches.open ? "size-3.5 rotate-90" : "size-3.5"}
              />
            </button>
          )}
          {renaming ? (
            <div
              className="flex h-full min-w-0 flex-1 items-center gap-2"
              style={{ paddingLeft: iconLeft }}
            >
              <span className="flex size-[18px] shrink-0 items-center justify-center">
                {icon}
              </span>
              <Input
                ref={inputRef}
                value={draft}
                maxLength={maxLength}
                aria-label={t("sidebar.rename")}
                className="h-7 flex-1 border-transparent bg-background px-1.5 text-[13px] shadow-none"
                onChange={(event) => setDraft(event.target.value)}
                onClick={(event) => event.stopPropagation()}
                onKeyDown={onInputKeyDown}
                onBlur={onInputBlur}
              />
            </div>
          ) : (
            <TreeRowOverflowTooltip text={title}>
              <button
                type="button"
                data-sidebar-row-primary=""
                onClick={handleSelect}
                className="flex h-full min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-md text-left text-[13px] outline-none focus-visible:ring-2 focus-visible:ring-ring"
                style={{ paddingLeft: branches ? 0 : iconLeft }}
              >
                <span className="flex size-[18px] shrink-0 items-center justify-center">
                  {icon}
                </span>
                <span className="min-w-0 flex-1 truncate font-medium">
                  {branchNumber
                    ? String(branchNumber).padStart(2, "0") + " · "
                    : null}
                  {title}
                </span>
                {badge && (
                  <span className="max-w-[35%] truncate rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                    {badge}
                  </span>
                )}
              </button>
            </TreeRowOverflowTooltip>
          )}
          {!renaming && branches && (
            <span
              className="mx-1 shrink-0 rounded bg-muted px-1.5 text-[11px] tabular-nums text-muted-foreground"
              title={t("sidebar.branchGroup", { count: branches.count })}
            >
              {branches.count}
            </span>
          )}
          {!renaming && (
            <div className="mr-1 flex items-center opacity-0 transition-opacity duration-100 group-hover/tree:opacity-100 group-focus-within/tree:opacity-100">
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                aria-label={t("sidebar.archive")}
                onClick={(event) => {
                  event.stopPropagation();
                  handleArchive();
                }}
              >
                <IconArchive />
              </Button>
            </div>
          )}
        </ContextMenuTrigger>
        {/* Rename suppresses restore so the editor keeps focus; other actions still return it. */}
        <ContextMenuContent
          className="w-44"
          finalFocus={() => restoreMenuFocus.current}
        >
          <ContextMenuItem onClick={() => setInformationOpen(true)}>
            {t("chat.sessionInformation")}
          </ContextMenuItem>
          <ContextMenuItem onClick={beginRename}>
            <IconPencil />
            {t("sidebar.rename")}
          </ContextMenuItem>
          <ContextMenuItem onClick={handleArchive}>
            <IconArchive />
            {t("sidebar.archive")}
          </ContextMenuItem>
          <ContextMenuSeparator />
          <ContextMenuItem variant="destructive" onClick={handleDelete}>
            <IconTrash />
            {t("common.delete")}
          </ContextMenuItem>
        </ContextMenuContent>
      </ContextMenu>
    </>
  );
});

/** Marks a session that finished a turn the user has not opened yet. */
function UnreadDot({ label }: { label: string }) {
  return (
    <span
      role="img"
      aria-label={label}
      className="size-2 rounded-full bg-sky-500"
    />
  );
}

import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@ora/ui";
import type { Session } from "@ora/contracts";
import { useManagedChats } from "../../state/hooks/use-managed-chats";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import {
  useDraftSessionsStore,
  type DraftPlacement,
} from "../../state/stores/draft-sessions-store";
import { recentChatRoots } from "./recent-chat-roots";
import { SessionBranchTree } from "./branch-group-row";
import { DraftSessionTreeRow } from "./draft-session-tree-row";
import { sidebarSessionTitle } from "./sidebar-session-title";

export function ManagedChatTree({
  sessions,
  drafts,
  mixed,
  needle,
}: {
  sessions: Session[];
  drafts: DraftPlacement[];
  mixed: boolean;
  needle: string;
}) {
  const { t } = useTranslation();
  const [all, setAll] = useState(false);
  const selected = useWorkspaceSelectionStore((s) => s.selection.sessionId);
  const { data } = useManagedChats();
  const byId = new Map(data?.chats.map((c) => [c.workspaceId, c.updatedAt]));
  const chats = sessions
    .filter((s) => byId.has(s.workspaceId))
    .sort((a, b) => byId.get(b.workspaceId)! - byId.get(a.workspaceId)!);
  const { ids, total } = recentChatRoots(
    chats,
    selected,
    (s) => !needle || sidebarSessionTitle(s, t).toLowerCase().includes(needle),
    mixed && !all && !needle ? 3 : Infinity,
  );
  const matches = useDraftSessionsStore((s) => (needle ? s.drafts : undefined));
  const draftRows = drafts.filter(
    (d) =>
      d.projectId === null &&
      !data?.chats.some(
        (c) =>
          c.intentId === d.id &&
          (c.delivery === "accepted" ||
            c.delivery === "unknown" ||
            c.delivery === "acknowledged") &&
          c.sessionId &&
          sessions.some((s) => s.id === c.sessionId),
      ) &&
      (!matches ||
        matches.some(
          (m) => m.id === d.id && m.text.toLowerCase().includes(needle),
        )),
  );
  if (!draftRows.length && !total) return null;
  return (
    <section aria-label={t("managed.chats")} className="mb-2">
      <h2 className="flex h-8 items-center pl-2 text-xs font-medium text-muted-foreground">
        {t("managed.chats")}
      </h2>
      {draftRows.map((d) => (
        <DraftSessionTreeRow key={d.id} draftId={d.id} depth={1} />
      ))}
      <SessionBranchTree
        sessions={chats}
        selected={selected}
        taskId={null}
        projectId={null}
        depth={1}
        searchNeedle={needle}
        rootIds={ids}
      />
      {mixed && !needle && total > 3 && (
        <Button
          variant="ghost"
          size="sm"
          onClick={() => setAll(!all)}
          aria-expanded={all}
        >
          {t(all ? "managed.less" : "managed.more")}
        </Button>
      )}
    </section>
  );
}

export function ManagedPendingButton() {
  const { t } = useTranslation();
  const { data, refetch } = useManagedChats();
  const selected = useWorkspaceSelectionStore((s) => s.selection.sessionId);
  const requests = data?.permissions;
  if (!requests?.length) return null;
  const next = requests.find((r) => r.sessionId !== selected) ?? requests[0]!;
  return (
    <Button
      variant="outline"
      size="sm"
      className="text-amber-700 dark:text-amber-300"
      onClick={async () => {
        const result = await refetch();
        if (
          result.isSuccess &&
          result.data.permissions.some(
            (p) =>
              p.sessionId === next.sessionId &&
              p.request.permissionRequestId ===
                next.request.permissionRequestId,
          )
        )
          useWorkspaceSelectionStore
            .getState()
            .selectSessionBeforeTask(next.sessionId, null);
      }}
    >
      {t("managed.pending", { count: requests.length })}
    </Button>
  );
}

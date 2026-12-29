import { IconArrowLeft, IconGitBranch } from "@tabler/icons-react";
import { Button } from "@ora/ui";
import { useTranslation } from "react-i18next";
import type { Session } from "@ora/contracts";

interface BranchBarProps {
  session: Session;
  sessions: readonly Session[];
  onSelectSession: (sessionId: string) => void;
}

/**
 * Shows branch provenance, parent jump, and source link at the
 * top of a branched conversation.
 */
export function BranchBar({
  session,
  sessions,
  onSelectSession,
}: BranchBarProps) {
  const { t } = useTranslation();
  const entry = session.entryId
    ? sessions.find((candidate) => candidate.id === session.entryId)
    : session;
  if (entry?.forkKind !== "after_turn") return null;
  const parentId = entry.parentSessionId;
  const parent = parentId
    ? sessions.find((candidate) => candidate.id === parentId)
    : undefined;
  return (
    <div
      data-branch-bar
      className="flex flex-wrap items-center gap-2 border-b border-border/70 bg-muted/30 px-3 py-1.5 text-xs text-muted-foreground sm:px-5"
    >
      <span className="flex items-center gap-1 font-medium text-foreground">
        <IconGitBranch className="size-3.5" />
        {t("chat.branch.label")}
      </span>
      {parentId &&
        (parent ? (
          <Button
            type="button"
            variant="ghost"
            size="xs"
            onClick={() => onSelectSession(parent.id)}
          >
            <IconArrowLeft className="size-3.5" />
            {t("chat.branch.jumpToSource", {
              title: parent.title ?? t("sidebar.newSession"),
            })}
          </Button>
        ) : (
          <span className="flex items-center gap-1 text-muted-foreground">
            {t("chat.branch.sourceDeleted")}
          </span>
        ))}
      {(session.sourceRanges?.length ?? 0) > 0 && (
        <span className="text-muted-foreground">
          {t("chat.branch.inheritedPrefixNote")}
        </span>
      )}
    </div>
  );
}

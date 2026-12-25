import {
  IconArrowLeft,
  IconChevronLeft,
  IconChevronRight,
  IconGitBranch,
} from "@tabler/icons-react";
import { Button } from "@ora/ui";
import { useTranslation } from "react-i18next";
import type { Session } from "@ora/contracts";
import { branchSiblings } from "./branch-helpers";

interface BranchBarProps {
  session: Session;
  sessions: readonly Session[];
  onSelectSession: (sessionId: string) => void;
}

/**
 * Shows branch provenance, parent jump, and sibling version switcher at the
 * top of a branched conversation.
 */
export function BranchBar({
  session,
  sessions,
  onSelectSession,
}: BranchBarProps) {
  const { t } = useTranslation();
  const isBranch = session.parentSessionId !== undefined;
  const siblings = branchSiblings(session, sessions);
  if (!isBranch && siblings.length <= 1) return null;

  const parentId = session.parentSessionId;
  const parent = parentId
    ? sessions.find((candidate) => candidate.id === parentId)
    : undefined;
  const siblingIndex = siblings.findIndex(
    (candidate) => candidate.id === session.id,
  );
  const currentIndex = siblingIndex >= 0 ? siblingIndex : 0;

  const switchSibling = (delta: number) => {
    if (siblings.length <= 1) return;
    const next =
      (currentIndex + delta + siblings.length) % siblings.length;
    const target = siblings[next];
    if (target) onSelectSession(target.id);
  };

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
      {siblings.length > 1 && (
        <span className="inline-flex items-center gap-1 rounded-md border border-border/70 bg-background px-1 py-0.5">
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            aria-label={t("chat.branch.previousVersion")}
            onClick={() => switchSibling(-1)}
          >
            <IconChevronLeft className="size-3.5" />
          </Button>
          <span className="min-w-8 text-center tabular-nums">
            {t("chat.branch.versionPosition", {
              current: currentIndex + 1,
              total: siblings.length,
            })}
          </span>
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            aria-label={t("chat.branch.nextVersion")}
            onClick={() => switchSibling(1)}
          >
            <IconChevronRight className="size-3.5" />
          </Button>
        </span>
      )}
      {(session.sourceRanges?.length ?? 0) > 0 && (
        <span className="text-muted-foreground">
          {t("chat.branch.inheritedPrefixNote")}
        </span>
      )}
    </div>
  );
}

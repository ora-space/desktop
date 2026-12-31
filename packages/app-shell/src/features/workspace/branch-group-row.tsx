import { sidebarSessionTitle } from "./sidebar-session-title";
import { Fragment } from "react";
import { useTranslation } from "react-i18next";
import type { Session } from "@ora/contracts";
import { groupSessionsForSidebar } from "../chat/branch-helpers";
import { entryId } from "../chat/entry-versions";
import { useUiStore } from "../../state/stores/ui-store";
import { SessionTreeRow } from "./session-tree-row";

interface Props {
  sessions: readonly Session[];
  selected: string | null;
  taskId: string | null;
  projectId: string | null;
  depth: 1 | 2;
  searchNeedle: string;
  rootIds?: ReadonlySet<string>;
}

export function SessionBranchTree({
  sessions,
  selected,
  taskId,
  projectId,
  depth,
  searchNeedle,
  rootIds,
}: Props) {
  const { t } = useTranslation();
  const { rows, roots, childrenByParentId } = groupSessionsForSidebar(
    sessions,
    selected,
  );
  const expanded = useUiStore((s) => s.expandedBranches);
  const toggle = useUiStore((s) => s.toggleBranch);
  // Search never mutates manual expansion.
  const forced = new Set<string>();
  if (searchNeedle || (projectId === null && selected)) {
    const parents = new Map<string, string>();
    for (const [id, children] of childrenByParentId)
      for (const child of children) parents.set(entryId(child), id);
    for (const session of rows) {
      if (
        session.id !== selected &&
        (!searchNeedle ||
          !sidebarSessionTitle(session, t).toLowerCase().includes(searchNeedle))
      )
        continue;
      let parent = parents.get(entryId(session));
      while (parent && !forced.has(parent)) {
        forced.add(parent);
        parent = parents.get(parent);
      }
    }
  }
  function row(session: Session, level: number): React.ReactNode {
    const id = entryId(session);
    const key = JSON.stringify([session.workspaceId, id]);
    const children = childrenByParentId.get(id);
    const open = forced.has(id) || expanded.has(key);
    const title = sidebarSessionTitle(session, t);
    return (
      <Fragment key={key}>
        <SessionTreeRow
          sessionId={session.id}
          taskId={taskId}
          projectId={projectId}
          depth={Math.min(depth + level, 4)}
          title={title}
          deleteAs="session"
          nested={level > 0}
          badge={
            !level && session.parentSessionId
              ? t("sidebar.branchSourceUnavailable")
              : undefined
          }
          branches={
            children && {
              count: children.length,
              open,
              forced: forced.has(id),
              toggle: () => toggle(key),
            }
          }
        />
        {open && children?.map((child) => row(child, level + 1))}
      </Fragment>
    );
  }
  return roots
    .filter((root) => !rootIds || rootIds.has(entryId(root)))
    .map((root) => row(root, 0));
}

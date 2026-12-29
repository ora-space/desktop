import { useState } from "react";
import { IconChevronRight, IconGitFork } from "@tabler/icons-react";
import { useTranslation } from "react-i18next";
import type { Session } from "@ora/contracts";
import { groupSiblingsByForkPoint } from "../chat/branch-helpers";
import { SessionTreeRow } from "./session-tree-row";

interface BranchGroupRowProps {
  branches: readonly Session[];
  /** All children grouped by parent id, used to render nested branch generations. */
  childrenByParentId?: ReadonlyMap<string, Session[]>;
  taskId: string | null;
  projectId: string;
  /** Depth of the owning row. */
  depth: 1 | 2 | 3;
  deleteAs: "session" | "task";
  searchNeedle: string;
}

/**
 * Collapsible branch group shown under its root session row so sibling versions
 * do not flood the sidebar. Each sibling group shows its version position.
 */
export function BranchGroupRow({
  branches,
  childrenByParentId,
  taskId,
  projectId,
  depth,
  deleteAs,
  searchNeedle,
}: BranchGroupRowProps) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  if (branches.length === 0) return null;

  const searchForcesOpen =
    searchNeedle.length > 0 &&
    branches.some((branch) =>
      branch.title?.toLowerCase().includes(searchNeedle),
    );
  const open = expanded || searchForcesOpen;
  const forkGroups = groupSiblingsByForkPoint(branches);
  const childDepth = Math.min(depth + 1, 3) as 2 | 3;

  return (
    <div data-branch-group>
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setExpanded((current) => !current)}
        className="flex h-8 w-full items-center gap-1.5 rounded-md text-left text-xs text-muted-foreground hover:bg-sidebar-accent/60"
        style={{ paddingLeft: `${8 + depth * 18}px` }}
      >
        <IconChevronRight
          className={`size-3.5 transition-transform ${open ? "rotate-90" : ""}`}
        />
        <IconGitFork className="size-3.5" />
        <span>{t("sidebar.branchGroup", { count: branches.length })}</span>
      </button>
      {open &&
        forkGroups.map((group, groupIndex) => (
          <div
            key={`${group[0]?.forkFromSeq ?? "empty"}-${groupIndex}`}
            data-branch-sibling-group
          >
            {group.map((branch, index) => (
              <div key={branch.entryId ?? branch.id}>
                <SessionTreeRow
                  sessionId={branch.id}
                  taskId={taskId}
                  projectId={projectId}
                  depth={childDepth}
                  title={
                    branch.title ??
                    (branch.forkTurn && !branch.editAccepted
                      ? t("chat.branch.fromTurn", { turn: branch.forkTurn })
                      : t("sidebar.newSession"))
                  }
                  deleteAs={deleteAs}
                  badge={
                    branch.branchNumber
                      ? undefined
                      : group.length > 1
                        ? t("sidebar.branchVersionPosition", {
                            current: index + 2,
                            total: group.length + 1,
                          })
                        : t("sidebar.branchVersionBadge")
                  }
                />
                {childrenByParentId && (
                  <BranchGroupRow
                    branches={childrenByParentId.get(branch.id) ?? []}
                    childrenByParentId={childrenByParentId}
                    taskId={taskId}
                    projectId={projectId}
                    depth={childDepth}
                    deleteAs={deleteAs}
                    searchNeedle={searchNeedle}
                  />
                )}
              </div>
            ))}
          </div>
        ))}
    </div>
  );
}

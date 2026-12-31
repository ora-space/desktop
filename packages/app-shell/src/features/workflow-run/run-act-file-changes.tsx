import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  IconChevronDown,
  IconChevronRight,
  IconFileDiff,
} from "@tabler/icons-react";
import { useTaskChangesNavigation } from "../diff/task-changes-navigation-context";
import { displayPath } from "../chat/turn-diff-files";
import type { WorkflowNodeFileChange } from "@ora/workflow-runtime";

interface RunActFileChangesProps {
  files: WorkflowNodeFileChange[];
}

/**
 * File changes a node incrementally made (recorded from the worktree git diff),
 * rendered in the Theater act inspector's outcomes section. Clicking a file
 * opens it in the run workspace's Changes panel — the same navigation the chat
 * pane uses for per-turn diffs.
 */
export function RunActFileChanges({ files }: RunActFileChangesProps) {
  const { t } = useTranslation();
  const changesNavigation = useTaskChangesNavigation();
  const [expanded, setExpanded] = useState(true);
  const totals = files.reduce(
    (result, file) => ({
      additions: result.additions + file.additions,
      deletions: result.deletions + file.deletions,
    }),
    { additions: 0, deletions: 0 },
  );

  if (files.length === 0) {
    return null;
  }

  return (
    <section
      aria-label={t("chat.turnDiff.title", { count: files.length })}
      className="overflow-hidden rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] shadow-2xs"
    >
      <header className="border-b border-border/60 bg-[var(--wf-surface-inset)]/60">
        <button
          type="button"
          className="flex min-h-10 w-full cursor-pointer items-center gap-2.5 px-3 py-2 text-left outline-none transition-colors hover:bg-[var(--wf-surface-inset)] focus-visible:bg-[var(--wf-surface-inset)] focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          aria-expanded={expanded}
          onClick={() => setExpanded((current) => !current)}
        >
          <IconChevronDown
            className={`size-3.5 shrink-0 text-muted-foreground transition-transform ${expanded ? "" : "-rotate-90"}`}
            aria-hidden="true"
          />
          <span className="flex size-7 shrink-0 items-center justify-center rounded-[var(--wf-radius-chip)] bg-violet-500/12 text-violet-700 dark:text-violet-300">
            <IconFileDiff className="size-4" />
          </span>
          <span className="min-w-0 flex-1 text-xs font-medium">
            {t("chat.turnDiff.title", { count: files.length })}
          </span>
          <span
            className="flex shrink-0 gap-1.5 font-mono text-[11px] font-medium tabular-nums"
            aria-label={t("chat.toolGroup.changeStats", totals)}
          >
            <span className="text-emerald-600 dark:text-emerald-400">
              +{totals.additions}
            </span>
            <span className="text-rose-600 dark:text-rose-400">
              -{totals.deletions}
            </span>
          </span>
        </button>
      </header>
      {expanded && (
        <div className="divide-y divide-border/60">
          {files.map((file) => {
            // The ACP diff path is absolute under the managed worktree; the task diff
            // matches on worktree-relative paths, so normalize before displaying and opening.
            const path = displayPath(
              file.path,
              changesNavigation?.workspaceCwd,
              changesNavigation?.onServer === true,
            );
            return (
              <button
                key={file.path}
                type="button"
                className="flex min-h-9 w-full cursor-pointer items-center gap-3 px-3 py-2 text-left outline-none transition-colors hover:bg-[var(--wf-surface-inset)]/70 focus-visible:bg-[var(--wf-surface-inset)]/70 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                onClick={() => changesNavigation?.openDiff(path)}
              >
                <span
                  className="min-w-0 flex-1 truncate font-mono text-[11px]"
                  title={path}
                >
                  {path}
                </span>
                <span
                  className="flex shrink-0 gap-1.5 font-mono text-[11px] tabular-nums"
                  aria-label={t("chat.toolGroup.changeStats", {
                    additions: file.additions,
                    deletions: file.deletions,
                  })}
                >
                  <span className="text-emerald-600 dark:text-emerald-400">
                    +{file.additions}
                  </span>
                  <span className="text-rose-600 dark:text-rose-400">
                    -{file.deletions}
                  </span>
                </span>
                <IconChevronRight className="size-3.5 shrink-0 text-muted-foreground" />
              </button>
            );
          })}
        </div>
      )}
    </section>
  );
}

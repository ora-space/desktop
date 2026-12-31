import { InteractionRequiredIcon } from "./interaction-required-icon";
import { useUiStore } from "../../state/stores/ui-store";
import {
  Fragment,
  memo,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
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
  IconChevronDown,
  IconChevronRight,
  IconPencil,
  IconRoute,
  IconTrash,
} from "@tabler/icons-react";
import { toDisplayRunStatus } from "@ora/workflow-runtime";
import { useRenameWorkflowRun } from "../../state/data/workflow-runs";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import type { WorkflowRunSummary } from "@ora/contracts";
import { runStatusTone } from "../workflow-run/run-status-style";
import { SidebarSectionEmpty } from "./sidebar-section-header";
import { workflowRunMatchesSidebarFilters } from "./sidebar-workflow-run-filter";
import { TreeRowOverflowTooltip } from "./tree-row-overflow-tooltip";
import { useInlineTreeRename } from "./use-inline-tree-rename";

/**
 * Mounts branch children while open; after the user reopens once, keeps them
 * mounted (hidden) on collapse so session rows and workflow queries do not
 * remount and flash.
 *
 * The first open→collapse cycle still unmounts so first-run expand-all does
 * not pin every subtree in memory. Search-forced expansion passes
 * `retainWhenCollapsed={false}` so clearing the query drops matching branches.
 */
export function TreeBranch({
  expanded,
  children,
  retainWhenCollapsed = true,
}: {
  expanded: boolean;
  children: ReactNode;
  /** When false, collapse always unmounts (search-forced expansion). */
  retainWhenCollapsed?: boolean;
}) {
  const [sticky, setSticky] = useState(false);
  const wasExpandedRef = useRef(expanded);
  const hadOpenBeforeRef = useRef(false);

  useEffect(() => {
    if (!retainWhenCollapsed) {
      wasExpandedRef.current = expanded;
      if (expanded) hadOpenBeforeRef.current = true;
      return;
    }
    if (expanded) {
      if (!wasExpandedRef.current && hadOpenBeforeRef.current) {
        setSticky(true);
      }
      hadOpenBeforeRef.current = true;
    }
    wasExpandedRef.current = expanded;
  }, [expanded, retainWhenCollapsed]);

  if (!retainWhenCollapsed) {
    if (!expanded) return null;
    return <>{children}</>;
  }

  if (expanded) return <>{children}</>;
  if (!sticky) return null;
  return (
    <div hidden inert>
      {children}
    </div>
  );
}

interface TreeRowCommand {
  label: string;
  icon: ReactNode;
  variant?: "destructive";
  /** Renders a divider above this item, matching session-row delete placement. */
  separatorBefore?: boolean;
  onSelect: () => void;
}

interface TreeRowProps {
  depth: 0 | 1 | 2;
  active: boolean;
  /**
   * Soft highlight when a descendant leaf is selected but this branch is
   * collapsed — keeps the open chat discoverable without changing expand state
   * or the real selection.
   */
  containsSelection?: boolean;
  /**
   * Soft highlight for create-focus rows that are not the live selection — shows
   * where New chat will land without implying the composer already switched.
   */
  createFocused?: boolean;
  icon: ReactNode;
  label: string;
  /**
   * Supplementary text revealed on row hover so rows stay clean by default; the
   * span keeps its layout space while invisible, so the label never reflows.
   */
  meta?: string;
  persistentMeta?: boolean;
  expanded?: boolean;
  onClick: () => void;
  /** Double-click shortcut; branch rows create a new task in place. */
  onDoubleClick?: () => void;
  /** Hover-only plus (create under a project or a new session under a worktree). */
  action?: ReactNode;
  /** Persists the inline rename; same editor as session rows. */
  onRename: (name: string) => Promise<unknown>;
  /** Right-click actions after Rename; overflow `···` menus are intentionally not used. */
  commands: TreeRowCommand[];
}

/**
 * One navigation row: click selects/toggles, right-click opens commands.
 *
 * The context-menu trigger wraps only the label so the hover plus can host its
 * own dropdown without nesting menus. A nested native button inside Base UI's
 * default trigger would swallow `contextmenu` in the Tauri WebKit/WebView2 shells.
 */
export function TreeRow({
  depth,
  active,
  containsSelection = false,
  createFocused = false,
  icon,
  label,
  meta,
  persistentMeta = false,
  expanded,
  onClick,
  onDoubleClick,
  action,
  onRename,
  commands,
}: TreeRowProps) {
  const { t } = useTranslation();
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
  } = useInlineTreeRename({ value: label, onCommit: onRename });

  // True leaf selection and collapsed-ancestor hint share the same selected
  // chrome; create-focus stays softer so New-chat targeting never looks live.
  const selected = active || containsSelection;
  const rowTone = selected
    ? "bg-sidebar-accent text-sidebar-accent-foreground"
    : createFocused
      ? "bg-sidebar-accent/45 text-sidebar-foreground ring-1 ring-inset ring-sidebar-accent/60"
      : "hover:bg-sidebar-accent/70";

  return (
    <div
      className={`group/tree flex h-9 items-center rounded-md transition-colors ${rowTone}`}
      data-selection-hint={containsSelection && !active ? "true" : undefined}
      data-create-focus={createFocused && !selected ? "true" : undefined}
    >
      <ContextMenu>
        <ContextMenuTrigger
          render={
            <div
              className="flex h-full min-w-0 flex-1 items-center"
              onContextMenu={(event) => event.preventDefault()}
            />
          }
        >
          {renaming ? (
            <div
              className="flex h-full min-w-0 flex-1 items-center gap-2"
              style={{ paddingLeft: `${8 + depth * 18}px` }}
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
            <TreeRowOverflowTooltip text={label}>
              <div
                role="button"
                data-sidebar-row-primary=""
                tabIndex={0}
                onClick={onClick}
                onDoubleClick={onDoubleClick}
                onKeyDown={(event) => {
                  if (event.key !== "Enter" && event.key !== " ") return;
                  event.preventDefault();
                  onClick();
                }}
                aria-expanded={expanded}
                className="flex h-full min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-md text-left text-[13px] outline-none focus-visible:ring-2 focus-visible:ring-ring"
                style={{ paddingLeft: `${8 + depth * 18}px` }}
              >
                <span className="relative flex size-[18px] shrink-0 items-center justify-center">
                  <span
                    className={`flex items-center justify-center transition-opacity duration-100 ${expanded === undefined ? "" : "group-hover/tree:opacity-0"}`}
                  >
                    {icon}
                  </span>
                  {expanded !== undefined &&
                    (expanded ? (
                      <IconChevronDown className="absolute size-4 opacity-0 transition-opacity duration-100 group-hover/tree:opacity-100" />
                    ) : (
                      <IconChevronRight className="absolute size-4 opacity-0 transition-opacity duration-100 group-hover/tree:opacity-100" />
                    ))}
                </span>
                <span className="min-w-0 flex-1 truncate font-medium">
                  {label}
                </span>
                {meta && (
                  <span
                    title={meta}
                    className={`min-w-0 max-w-28 shrink truncate text-[11px] ${persistentMeta ? "" : "opacity-0 transition-opacity duration-100 group-hover/tree:opacity-100 group-focus-within/tree:opacity-100"} ${active ? "text-sidebar-accent-foreground/80" : "text-muted-foreground"}`}
                  >
                    {meta}
                  </span>
                )}
              </div>
            </TreeRowOverflowTooltip>
          )}
        </ContextMenuTrigger>
        {/* Rename suppresses restore so the editor keeps focus; other actions still return it. */}
        <ContextMenuContent
          className="w-44"
          finalFocus={() => restoreMenuFocus.current}
        >
          <ContextMenuItem onClick={beginRename}>
            <IconPencil />
            {t("sidebar.rename")}
          </ContextMenuItem>
          {commands.map((command) => (
            <Fragment key={command.label}>
              {command.separatorBefore ? <ContextMenuSeparator /> : null}
              <ContextMenuItem
                variant={command.variant}
                onClick={command.onSelect}
              >
                {command.icon}
                {command.label}
              </ContextMenuItem>
            </Fragment>
          ))}
        </ContextMenuContent>
      </ContextMenu>
      {action && !renaming && (
        <div className="mr-1 flex items-center opacity-0 transition-opacity duration-100 group-hover/tree:opacity-100 group-focus-within/tree:opacity-100">
          {action}
        </div>
      )}
    </div>
  );
}

/**
 * Placeholder archive control until persistence ships.
 * Same toast as session rows so every tree leaf exposes the same control.
 */
function ArchiveButton() {
  const { t } = useTranslation();
  return (
    <Button
      type="button"
      variant="ghost"
      size="icon-sm"
      aria-label={t("sidebar.archive")}
      onClick={(event) => {
        event.stopPropagation();
        toast(t("sidebar.archiveSoon"));
      }}
    >
      <IconArchive />
    </Button>
  );
}

/** Renders workflow runs belonging to one workspace within a project run query. */
export const ProjectWorkflowRunRows = memo(function ProjectWorkflowRunRows({
  projectId,
  workspaceId,
  taskId,
  depth,
  activeRunId,
  projectRuns,
  searchNeedle,
  emptyLabel,
  emptyFilteredLabel,
}: {
  projectId: string;
  workspaceId: string | null;
  taskId?: string;
  depth: 1 | 2;
  activeRunId: string | null;
  projectRuns: readonly WorkflowRunSummary[];
  /** Lowercased sidebar search; empty string means no title filter. */
  searchNeedle: string;
  emptyLabel?: string;
  emptyFilteredLabel?: string;
}) {
  const statusFilter = useUiStore(
    (state) => state.workflowRunStatusFilterByProjectId[projectId] ?? "all",
  );

  const { mutateAsync: renameWorkflowRun } = useRenameWorkflowRun();
  const rename = useCallback(
    (runId: string, name: string) =>
      renameWorkflowRun({ runId, name, projectId }),
    [projectId, renameWorkflowRun],
  );
  const runs = useMemo(
    () =>
      projectRuns.filter(
        (run) =>
          run.workspaceId === workspaceId &&
          workflowRunMatchesSidebarFilters(run, statusFilter, searchNeedle),
      ),
    [projectRuns, searchNeedle, statusFilter, workspaceId],
  );
  if (runs.length === 0) {
    if (emptyLabel === undefined) return null;
    return (
      <SidebarSectionEmpty depth={depth}>
        {statusFilter === "all"
          ? emptyLabel
          : (emptyFilteredLabel ?? emptyLabel)}
      </SidebarSectionEmpty>
    );
  }
  return (
    <>
      {runs.map((run) => (
        <WorkflowRunTreeRow
          key={run.id}
          projectId={projectId}
          taskId={taskId}
          runId={run.id}
          name={run.name}
          status={run.status}
          version={run.version}
          workflowDeleted={run.workflowDeleted}
          depth={depth}
          active={activeRunId === run.id}
          rename={rename}
        />
      ))}
    </>
  );
});

// Run notifications refresh the project query. Only display and selection
// changes should render an existing row and its menus again.
const WorkflowRunTreeRow = memo(function WorkflowRunTreeRow({
  projectId,
  taskId,
  runId,
  name,
  status,
  version,
  workflowDeleted,
  depth,
  active,
  rename,
}: {
  projectId: string;
  taskId?: string;
  runId: string;
  name: string;
  status: WorkflowRunSummary["status"];
  version: WorkflowRunSummary["version"];
  workflowDeleted: WorkflowRunSummary["workflowDeleted"];
  depth: 1 | 2;
  active: boolean;
  rename: (runId: string, name: string) => Promise<unknown>;
}) {
  const { t } = useTranslation();
  // List/wire `awaitingInput` is the same HITL pause Theater spells `awaiting_input`.
  const displayStatus = toDisplayRunStatus(status);
  return (
    <TreeRow
      depth={depth}
      active={active}
      icon={
        displayStatus === "awaiting_input" ? (
          <InteractionRequiredIcon />
        ) : (
          <span className="relative flex size-[18px] items-center justify-center">
            <IconRoute className="size-4 text-muted-foreground" aria-hidden />
            <span
              className={`absolute -right-0.5 -top-0.5 size-1.5 rounded-full ${runStatusTone(displayStatus).dot}`}
              aria-label={t(`workflowRun.status.${displayStatus}`)}
            />
          </span>
        )
      }
      label={name}
      meta={workflowDeleted ? t("workflowRun.workflowDeleted") : version}
      persistentMeta={workflowDeleted}
      onClick={() =>
        useWorkspaceSelectionStore
          .getState()
          .selectWorkflowRun(runId, projectId, taskId)
      }
      action={<ArchiveButton />}
      onRename={(nextName) => rename(runId, nextName)}
      commands={[
        {
          label: t("sidebar.archive"),
          icon: <IconArchive />,
          onSelect: () => toast(t("sidebar.archiveSoon")),
        },
        {
          label: t("common.delete"),
          icon: <IconTrash />,
          variant: "destructive",
          separatorBefore: true,
          onSelect: () =>
            useUiStore.getState().setDeleteTarget({
              kind: "workflowRun",
              id: runId,
              name,
              projectId,
            }),
        },
      ]}
    />
  );
});

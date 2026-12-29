import { Fragment, memo } from "react";
import { useTranslation } from "react-i18next";
import {
  IconFolder,
  IconFolderOpen,
  IconFolderX,
  IconGitBranch,
  IconTrash,
} from "@tabler/icons-react";
import type {
  Project,
  Session,
  Task,
  WorkflowRunSummary,
} from "@ora/contracts";
import type { DraftPlacement } from "../../state/stores/draft-sessions-store";
import { useUiStore } from "../../state/stores/ui-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { startSessionDraft } from "../../state/session-drafts";
import {
  useUpdateProject,
  useUpdateTask,
} from "../../state/hooks/use-workspace-mutations";
import { DraftSessionTreeRow } from "./draft-session-tree-row";
import { SessionTreeRow } from "./session-tree-row";
import { BranchGroupRow } from "./branch-group-row";
import {
  collapseOrphanRoots,
  groupSessionsForSidebar,
} from "../chat/branch-helpers";
import { SidebarCreateMenu } from "./sidebar-create-menu";
import { SidebarSectionEmpty, SidebarSection } from "./sidebar-section-header";
import { WorkflowRunStatusFilterMenu } from "./workflow-run-status-filter-menu";
import {
  ProjectWorkflowRunRows,
  TreeBranch,
  TreeRow,
} from "./workspace-tree-row";

import { useWorkflowRunsByProject } from "../../state/data/workflow-runs";
import { localizeContractError } from "../../i18n/contract-error";
const EMPTY_RUNS: WorkflowRunSummary[] = [];
const EMPTY_SESSIONS: Session[] = [];
const EMPTY_DRAFTS: DraftPlacement[] = [];

interface ProjectTreeNodeProps {
  project: Project;
  mainWorkspaceId: string | null;
  /** The main folder was not found on the last workspace probe. */
  directoryMissing: boolean;
  tasks: readonly Task[];
  sessionsByWorkspaceId: ReadonlyMap<string, readonly Session[]>;
  directSessions: readonly Session[];
  directDrafts: readonly DraftPlacement[];
  worktreeDraftsByTaskId: ReadonlyMap<string, readonly DraftPlacement[]>;
  /** Search forces branches open without mutating persisted expand sets. */
  forceExpanded: boolean;
  /** Lowercased sidebar search; empty string means no title filter. */
  searchNeedle: string;
}

/**
 * True when this project's visible tree props are referentially unchanged.
 *
 * The parent rebuilds the sessions/tasks Maps on any list write; only the
 * buckets for *this* project's tasks matter for memoization.
 */
function projectTreeNodePropsEqual(
  prev: ProjectTreeNodeProps,
  next: ProjectTreeNodeProps,
): boolean {
  if (prev.project !== next.project) return false;
  if (prev.mainWorkspaceId !== next.mainWorkspaceId) return false;
  if (prev.directoryMissing !== next.directoryMissing) return false;
  if (prev.tasks !== next.tasks) return false;
  if (prev.forceExpanded !== next.forceExpanded) return false;
  if (prev.searchNeedle !== next.searchNeedle) return false;
  if (prev.directDrafts !== next.directDrafts) return false;
  if (prev.directSessions !== next.directSessions) return false;
  for (const task of next.tasks) {
    if (
      prev.sessionsByWorkspaceId.get(task.workspaceId) !==
      next.sessionsByWorkspaceId.get(task.workspaceId)
    ) {
      return false;
    }
    if (
      prev.worktreeDraftsByTaskId.get(task.id) !==
      next.worktreeDraftsByTaskId.get(task.id)
    ) {
      return false;
    }
  }
  return true;
}

/**
 * One project row and its descendants. Expand state is subscribed per id so
 * toggling another project does not reconcile this subtree.
 */
export const ProjectTreeNode = memo(function ProjectTreeNode({
  project,
  mainWorkspaceId,
  directoryMissing,
  tasks,
  sessionsByWorkspaceId,
  directSessions,
  directDrafts,
  worktreeDraftsByTaskId,
  forceExpanded,
  searchNeedle,
}: ProjectTreeNodeProps) {
  const { t } = useTranslation();
  const updateProject = useUpdateProject();
  const projectOpen =
    useUiStore((s) => s.expandedProjects.has(project.id)) || forceExpanded;

  // The project owns the query even when every section is hidden or collapsed.
  const runs = useWorkflowRunsByProject(project.id, { enabled: projectOpen });
  const projectRuns = runs.data ?? EMPTY_RUNS;
  const hasMainRuns = projectRuns.some(
    (run) => run.workspaceId === mainWorkspaceId,
  );
  // A failed background refresh can still have usable cached rows.
  const showMain = !runs.isSuccess || hasMainRuns;
  const filter = <WorkflowRunStatusFilterMenu projectId={project.id} />;
  const section = { projectId: project.id, forceExpanded };
  const selectedVersion = useWorkspaceSelectionStore(
    (s) => s.selection.sessionId,
  );
  const projectSelected = useWorkspaceSelectionStore(
    (s) =>
      s.selection.projectId === project.id &&
      s.selection.taskId === null &&
      s.selection.sessionId === null &&
      s.selection.draftId === null &&
      s.selection.workflowRunId === null,
  );
  const projectContainsSelection = useWorkspaceSelectionStore((s) => {
    const { selection } = s;
    return (
      selection.projectId === project.id &&
      (selection.taskId !== null ||
        selection.sessionId !== null ||
        selection.draftId !== null ||
        selection.workflowRunId !== null)
    );
  });
  const projectCreateFocused = useWorkspaceSelectionStore((s) => {
    const { createFocus, selection } = s;
    return (
      createFocus !== null &&
      createFocus.projectId === project.id &&
      createFocus.taskId === null &&
      !(
        selection.projectId === createFocus.projectId &&
        selection.taskId === createFocus.taskId
      )
    );
  });
  const activeRunId = useWorkspaceSelectionStore((s) =>
    s.selection.projectId === project.id ? s.selection.workflowRunId : null,
  );

  const projectSessionIds = [
    ...directSessions.map((session) => session.id),
    ...tasks.flatMap((task) =>
      (sessionsByWorkspaceId.get(task.workspaceId) ?? EMPTY_SESSIONS).map(
        (session) => session.id,
      ),
    ),
  ];

  // One create path shared by the hover plus and the double-click shortcut.
  const startNewTask = () =>
    startSessionDraft({ projectId: project.id, taskId: null });

  return (
    <div>
      <TreeRow
        depth={0}
        active={projectSelected}
        containsSelection={!projectOpen && projectContainsSelection}
        createFocused={projectCreateFocused}
        icon={
          directoryMissing ? (
            <IconFolderX
              className="size-[18px] text-amber-600 dark:text-amber-400"
              aria-label={t("sidebar.projectDirectoryMissing")}
            />
          ) : projectOpen ? (
            <IconFolderOpen className="size-[18px] text-muted-foreground" />
          ) : (
            <IconFolder className="size-[18px] text-muted-foreground" />
          )
        }
        label={project.name}
        meta={
          directoryMissing ? t("sidebar.projectDirectoryMissing") : undefined
        }
        expanded={projectOpen}
        onClick={() => {
          useWorkspaceSelectionStore
            .getState()
            .setCreateFocus({ projectId: project.id, taskId: null });
          useUiStore.getState().toggleProjectExpand(project.id);
        }}
        onDoubleClick={startNewTask}
        action={
          <SidebarCreateMenu
            projectId={project.id}
            workspaceId={mainWorkspaceId}
            scope="project"
            onNewTask={startNewTask}
          />
        }
        onRename={(name) => updateProject.mutateAsync({ project, name })}
        commands={[
          {
            label: t("common.delete"),
            icon: <IconTrash />,
            variant: "destructive",
            onSelect: () =>
              useUiStore.getState().setDeleteTarget({
                kind: "project",
                id: project.id,
                name: project.name,
                sessionIds: projectSessionIds,
              }),
          },
        ]}
      />
      <TreeBranch expanded={projectOpen} retainWhenCollapsed={!forceExpanded}>
        {showMain && (
          <SidebarSection
            {...section}
            group="workflows"
            label={t("sidebar.sectionWorkflows")}
            action={filter}
          >
            {runs.isPending && (
              <SidebarSectionEmpty>{t("sidebar.loading")}</SidebarSectionEmpty>
            )}
            {runs.isError && (
              <SidebarSectionEmpty>
                <span role="alert">{localizeContractError(runs.error, t)}</span>
              </SidebarSectionEmpty>
            )}
            {hasMainRuns && (
              <ProjectWorkflowRunRows
                projectId={project.id}
                workspaceId={mainWorkspaceId}
                depth={1}
                projectRuns={projectRuns}
                searchNeedle={searchNeedle}
                emptyLabel={t("sidebar.noMatchingRuns")}
                emptyFilteredLabel={t("sidebar.emptyWorkflowsFiltered")}
                activeRunId={activeRunId}
                onSelectRun={(runId) =>
                  useWorkspaceSelectionStore
                    .getState()
                    .selectWorkflowRun(runId, project.id)
                }
                onDeleteRun={(run) =>
                  useUiStore.getState().setDeleteTarget({
                    kind: "workflowRun",
                    id: run.id,
                    name: run.name,
                    projectId: project.id,
                  })
                }
              />
            )}
          </SidebarSection>
        )}
        {(directDrafts.length > 0 || directSessions.length > 0) && (
          <SidebarSection
            {...section}
            group="sessions"
            label={t("sidebar.sectionSessions")}
          >
            {directDrafts.map((draft) => (
              <DraftSessionTreeRow
                key={draft.id}
                draftId={draft.id}
                depth={1}
              />
            ))}
            {(() => {
              const { roots, childrenByParentId } = groupSessionsForSidebar(
                directSessions,
                selectedVersion,
              );
              return collapseOrphanRoots(roots).map(
                ({ session, orphanSiblings }) => (
                  <Fragment key={session.entryId ?? session.id}>
                    <SessionTreeRow
                      sessionId={session.id}
                      taskId={null}
                      projectId={project.id}
                      depth={1}
                      title={session.title ?? t("sidebar.newSession")}
                      deleteAs="session"
                      badge={
                        session.parentSessionId === undefined
                          ? undefined
                          : t("chat.branch.sourceDeleted")
                      }
                    />
                    <BranchGroupRow
                      branches={[
                        ...orphanSiblings,
                        ...(childrenByParentId.get(session.id) ??
                          EMPTY_SESSIONS),
                      ]}
                      childrenByParentId={childrenByParentId}
                      taskId={null}
                      projectId={project.id}
                      depth={1}
                      deleteAs="session"
                      searchNeedle={searchNeedle}
                    />
                  </Fragment>
                ),
              );
            })()}
          </SidebarSection>
        )}
        {tasks.length > 0 && (
          <SidebarSection
            {...section}
            group="worktrees"
            label={t("sidebar.sectionWorktrees")}
            action={!showMain && projectRuns.length > 0 ? filter : undefined}
          >
            {tasks.map((task) => {
              const taskSessions =
                sessionsByWorkspaceId.get(task.workspaceId) ?? EMPTY_SESSIONS;
              return (
                <WorktreeTaskNode
                  key={task.id}
                  projectRuns={projectRuns}
                  task={task}
                  projectId={project.id}
                  sessions={taskSessions}
                  drafts={worktreeDraftsByTaskId.get(task.id) ?? EMPTY_DRAFTS}
                  forceExpanded={forceExpanded}
                  searchNeedle={searchNeedle}
                />
              );
            })}
          </SidebarSection>
        )}
      </TreeBranch>
    </div>
  );
}, projectTreeNodePropsEqual);

interface WorktreeTaskNodeProps {
  projectRuns: readonly WorkflowRunSummary[];
  task: Task;
  projectId: string;
  sessions: readonly Session[];
  drafts: readonly DraftPlacement[];
  forceExpanded: boolean;
  searchNeedle: string;
}

/**
 * Worktree task row with its own expand subscription so collapsing one task
 * does not rebuild sibling task session lists.
 */
const WorktreeTaskNode = memo(function WorktreeTaskNode({
  projectRuns,
  task,
  projectId,
  sessions,
  drafts,
  forceExpanded,
  searchNeedle,
}: WorktreeTaskNodeProps) {
  const { t } = useTranslation();
  const updateTask = useUpdateTask();
  const taskOpen =
    useUiStore((s) => s.expandedTasks.has(task.id)) || forceExpanded;

  const selectedVersion = useWorkspaceSelectionStore(
    (s) => s.selection.sessionId,
  );
  const taskSelected = useWorkspaceSelectionStore(
    (s) =>
      s.selection.taskId === task.id &&
      s.selection.sessionId === null &&
      s.selection.draftId === null,
  );
  const taskContainsSelection = useWorkspaceSelectionStore(
    (s) =>
      s.selection.taskId === task.id &&
      (s.selection.sessionId !== null || s.selection.draftId !== null),
  );
  const activeRunId = useWorkspaceSelectionStore((s) =>
    s.selection.taskId === task.id ? s.selection.workflowRunId : null,
  );
  const taskCreateFocused = useWorkspaceSelectionStore((s) => {
    const { createFocus, selection } = s;
    return (
      createFocus?.taskId === task.id &&
      !(
        selection.projectId === createFocus.projectId &&
        selection.taskId === createFocus.taskId
      )
    );
  });

  // One create path shared by the hover plus and the double-click shortcut.
  const startNewTask = () =>
    startSessionDraft({ projectId: task.projectId, taskId: task.id });

  return (
    <div>
      <TreeRow
        depth={1}
        active={taskSelected}
        containsSelection={!taskOpen && taskContainsSelection}
        createFocused={taskCreateFocused}
        icon={
          <IconGitBranch
            className="size-4 text-muted-foreground"
            aria-label={t("sidebar.worktreeTask")}
          />
        }
        label={task.title}
        expanded={taskOpen}
        onClick={() => {
          useWorkspaceSelectionStore
            .getState()
            .setCreateFocus({ projectId, taskId: task.id });
          useUiStore.getState().toggleTaskExpand(task.id);
        }}
        onDoubleClick={startNewTask}
        action={
          <SidebarCreateMenu
            projectId={projectId}
            workspaceId={task.workspaceId}
            taskId={task.id}
            scope="task"
            onNewTask={startNewTask}
          />
        }
        onRename={(name) => updateTask.mutateAsync({ task, title: name })}
        commands={[
          {
            label: t("common.delete"),
            icon: <IconTrash />,
            variant: "destructive",
            onSelect: () =>
              useUiStore.getState().setDeleteTarget({
                kind: "task",
                id: task.id,
                name: task.title,
                sessionIds: sessions.map((session) => session.id),
              }),
          },
        ]}
      />
      <TreeBranch expanded={taskOpen} retainWhenCollapsed={!forceExpanded}>
        <ProjectWorkflowRunRows
          projectId={projectId}
          workspaceId={task.workspaceId}
          depth={2}
          emptyLabel={
            projectRuns.some((run) => run.workspaceId === task.workspaceId)
              ? t("sidebar.noMatchingRuns")
              : undefined
          }
          emptyFilteredLabel={t("sidebar.emptyWorkflowsFiltered")}
          projectRuns={projectRuns}
          searchNeedle={searchNeedle}
          activeRunId={activeRunId}
          onSelectRun={(runId) =>
            useWorkspaceSelectionStore
              .getState()
              .selectWorkflowRun(runId, projectId, task.id)
          }
          onDeleteRun={(run) =>
            useUiStore.getState().setDeleteTarget({
              kind: "workflowRun",
              id: run.id,
              name: run.name,
              projectId,
            })
          }
        />
        {drafts.map((draft) => (
          <DraftSessionTreeRow key={draft.id} draftId={draft.id} depth={2} />
        ))}
        {(() => {
          const { roots, childrenByParentId } = groupSessionsForSidebar(
            sessions,
            selectedVersion,
          );
          return collapseOrphanRoots(roots).map(
            ({ session, orphanSiblings }) => (
              <Fragment key={session.entryId ?? session.id}>
                <SessionTreeRow
                  sessionId={session.id}
                  taskId={task.id}
                  projectId={projectId}
                  depth={2}
                  title={session.title ?? t("sidebar.newSession")}
                  deleteAs="session"
                  badge={
                    session.parentSessionId === undefined
                      ? undefined
                      : t("chat.branch.sourceDeleted")
                  }
                />
                <BranchGroupRow
                  branches={[
                    ...orphanSiblings,
                    ...(childrenByParentId.get(session.id) ?? EMPTY_SESSIONS),
                  ]}
                  childrenByParentId={childrenByParentId}
                  taskId={task.id}
                  projectId={projectId}
                  depth={2}
                  deleteAs="session"
                  searchNeedle={searchNeedle}
                />
              </Fragment>
            ),
          );
        })()}
      </TreeBranch>
    </div>
  );
});

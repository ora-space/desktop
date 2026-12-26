import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import { RemoteContractError } from "@ora/contracts";
import type { PreviewWorkflowRunResumeResponse, Skill } from "@ora/contracts";
import { createMemoryWorkflowRuntime } from "@ora/workflow-runtime/memory";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { appI18n, translationResources } from "../../i18n/i18n-instance";
import { ResumeRunDialog } from "./resume-run-dialog";
import { useWorkflowEditorStore } from "../workflow-editor/workflow-editor-store";
import { useUiStore } from "../../state/stores/ui-store";
import {
  RESUME_ROLLBACK_UNAVAILABLE_REASONS,
  ROLLBACK_UNAVAILABLE_KEYS,
  rollbackUnavailableReasonText,
} from "./resume-rollback";
import { NODE_FAILURE_KINDS } from "./node-failure-kinds";

const PREVIEW: PreviewWorkflowRunResumeResponse = {
  resumable: true,
  failedNodes: [
    {
      nodeId: "c",
      nodeRunId: "nr-c",
      startedAt: 40n,
      checkpoint: "abc",
      checkpointError: null,
      nodeFileChanges: [
        { path: "f1", additions: 1n, deletions: 0n },
        { path: "f2", additions: 1n, deletions: 0n },
      ],
      changedSinceCheckpoint: [
        { path: "f1", additions: 1n, deletions: 0n },
        { path: "f2", additions: 1n, deletions: 0n },
        { path: "f3", additions: 1n, deletions: 0n },
      ],
    },
  ],
  nodeFilesAvailable: true,
  nodeFilesUnavailableReason: null,
  checkpointAvailable: true,
  checkpointUnavailableReason: null,
  nodeFilesConfirmation: {
    confirmation: "node-confirmation",
    changes: [{ path: "f1", operation: "restore" }, {
      path: "f2",
      operation: "delete",
    }],
  },
  checkpointConfirmation: {
    confirmation: "checkpoint-confirmation",
    changes: [{ path: "f1", operation: "restore" }, {
      path: "f2",
      operation: "delete",
    }, { path: "f3", operation: "restore" }],
  },
  currentSnapshotId: "snap-1",
  currentSnapshotVersion: "v1",
  publishedSnapshotId: null,
  publishedSnapshotVersion: null,
  publishedSnapshotSwitchable: false,
  publishedSnapshotIncompatibleReason: null,
};

/** Builds a dialog harness with mocked preview and resume operations. */
function renderDialog(
  preview: PreviewWorkflowRunResumeResponse,
  resumeFromFailure = vi.fn(async (request: { runId: string }) => ({
    run: {
      id: request.runId,
      workspaceId: "workspace-1",
      workflowId: "workflow-1",
      snapshotId: "snap-1",
      name: "run",
      status: "running" as const,
      state: null,
      input: null,
      output: null,
      error: null,
      startedAt: null,
      finishedAt: null,
      createdAt: 1n,
      updatedAt: 1n,
    },
    preRollbackCheckpoint: null,
  })),
  inspect?: TestHandlers["inspectWorkflowSkillAmbiguities"],
  listSkills?: TestHandlers["listSkills"],
) {
  const previewResume = vi.fn(async () => preview);
  const handlers: TestHandlers = {
    previewWorkflowRunResume: previewResume,
    resumeWorkflowRunFromFailure: resumeFromFailure,
    ...(inspect ? { inspectWorkflowSkillAmbiguities: inspect } : {}),
    ...(listSkills ? { listSkills } : {}),
  };
  const client = createTestClient(handlers);
  const runtime = createMemoryWorkflowRuntime();
  const Wrapper = createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
    runtime,
  );
  const onResumed = vi.fn();
  const onOpenChange = vi.fn();
  render(
    <Wrapper>
      <ResumeRunDialog
        open
        runId="run-1"
        workflowId="workflow-1"
        onOpenChange={onOpenChange}
        onResumed={onResumed}
      />
    </Wrapper>,
  );
  return { previewResume, resumeFromFailure, onResumed, onOpenChange, runtime };
}

describe("ResumeRunDialog", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("zh-CN");
    act(() => {
      useWorkflowEditorStore.setState({
        selectedWorkflowId: null,
        nodeFocusRequest: null,
        actions: null,
      });
      useUiStore.getState().setWorkflowEditorOpen(false);
    });
  });

  it.each([false, true])(
    "locates ambiguities from the exact resume snapshot (use published: %s)",
    async (usePublished) => {
      const user = userEvent.setup();
      const resume = vi.fn().mockRejectedValue(
        new RemoteContractError(
          {
            requestId: "req-ambiguous",
            code: "workflow_skill_ambiguous",
            params: {
              nodeId: "failed",
              nodeTitle: "失败节点",
              skillRef: "review",
              candidates: [],
            },
          },
          "resumeWorkflowRunFromFailure",
        ),
      );
      const inspect = vi.fn<
        NonNullable<TestHandlers["inspectWorkflowSkillAmbiguities"]>
      >(async (request) => ({
        snapshotId: request.snapshotId ?? "unexpected",
        isCurrentPublished: usePublished,
        draftMatchesPublished: true,
        blockingNodes: [{ nodeId: "blocked", nodeTitle: "阻塞节点" }],
        staleLocalSkills: [],
        groups: [
          {
            groupKey: "review",
            displayName: "review",
            oldReferences: ["review"],
            affectedNodes: [
              { nodeId: "failed", nodeTitle: "失败节点" },
              { nodeId: "other", nodeTitle: "失败节点" },
            ],
            candidates: [],
          },
        ],
      }));
      const { onOpenChange, onResumed, runtime } = renderDialog(
        {
          ...PREVIEW,
          publishedSnapshotId: "snap-2",
          publishedSnapshotVersion: "v2",
          publishedSnapshotSwitchable: true,
        },
        resume,
        inspect,
      );
      await screen.findByText(/改用当前发布版本/);
      if (usePublished) await user.click(screen.getByRole("checkbox"));
      await user.click(screen.getByRole("button", { name: "从失败处继续" }));
      const editor = await screen.findByRole("button", { name: "前往编辑器" });
      expect(inspect).toHaveBeenCalledWith(
        {
          workflowId: "workflow-1",
          snapshotId: usePublished ? "snap-2" : "snap-1",
        },
        { signal: expect.any(AbortSignal) },
      );
      expect(screen.getByRole("alert")).toHaveTextContent(
        "续跑不会自动改写或发布",
      );
      expect(screen.getByRole("alert")).toHaveTextContent(
        "包含多个 Skill 的插件",
      );
      await user.click(editor);
      expect(useWorkflowEditorStore.getState().nodeFocusRequest).toEqual({
        workflowId: "workflow-1",
        nodeIds: ["failed", "blocked", "other"],
      });
      expect(onResumed).not.toHaveBeenCalled();
      expect(onOpenChange).toHaveBeenCalledWith(false);
      expect(resume).toHaveBeenCalledTimes(1);
      runtime.dispose();
    },
  );

  it("explains a frozen local Skill binding and locates the node in the editor", async () => {
    const user = userEvent.setup();
    const resume = vi.fn().mockRejectedValue(
      new RemoteContractError(
        {
          requestId: "req-local-skill",
          code: "workflow_skill_not_found",
          params: {
            nodeId: "agent-1",
            nodeTitle: "评审节点",
            skillId: "old-local-uuid",
            localSkillName: "review",
          },
        },
        "resumeWorkflowRunFromFailure",
      ),
    );
    const { onResumed, runtime } = renderDialog(
      PREVIEW,
      resume,
      undefined,
      async () => ({
        skills: [
          {
            id: "new-local-uuid",
            namespace: "local",
            name: "review",
            description: "",
            source: { kind: "local" },
            availability: "available",
          },
        ],
        storageRootReachable: true,
      }),
    );
    await screen.findByText(/节点 c：/);
    const dialog = screen.getByRole("alertdialog");
    await user.click(
      within(dialog).getByRole("button", { name: "从失败处继续" }),
    );
    expect(
      await screen.findByText(/当前运行冻结了旧的本地 Skill 绑定/),
    ).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("review（本地）");
    expect(screen.queryByText(/old-local-uuid/)).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "前往编辑器" }));
    expect(useWorkflowEditorStore.getState().nodeFocusRequest).toEqual({
      workflowId: "workflow-1",
      nodeIds: ["agent-1"],
    });
    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
    expect(onResumed).not.toHaveBeenCalled();
    runtime.dispose();
  });

  it.each(["missing", "same-id-unavailable", "portable-unavailable"] as const)(
    "guides re-importing the same local Skill when recovery is %s",
    async (scenario) => {
      const user = userEvent.setup();
      const resume = vi.fn().mockRejectedValue(
        new RemoteContractError(
          {
            requestId: "req-local-skill",
            code: "workflow_skill_not_found",
            params: {
              nodeId: "agent-1",
              nodeTitle: "评审节点",
              skillId:
                scenario === "portable-unavailable"
                  ? "local:review"
                  : "old-local-uuid",
              localSkillName: "review",
            },
          },
          "resumeWorkflowRunFromFailure",
        ),
      );
      const skills: Skill[] =
        scenario === "missing"
          ? []
          : [
              {
                id: "old-local-uuid",
                namespace: "local",
                name: "review",
                description: "",
                source: { kind: "local" },
                availability: "unavailable",
              },
            ];
      const { onResumed, runtime } = renderDialog(
        PREVIEW,
        resume,
        undefined,
        async () => ({ skills, storageRootReachable: true }),
      );
      await screen.findByText(/节点 c：/);
      const dialog = screen.getByRole("alertdialog");
      await user.click(
        within(dialog).getByRole("button", { name: "从失败处继续" }),
      );
      expect(
        await screen.findByText(/重新导入同名本地 Skill「review」后即可继续本次运行/),
      ).toBeInTheDocument();
      expect(screen.getByRole("alert")).not.toHaveTextContent("启动新运行");
      expect(
        screen.queryByRole("button", { name: "前往编辑器" }),
      ).not.toBeInTheDocument();
      expect(onResumed).not.toHaveBeenCalled();
      runtime.dispose();
    },
  );

  it.each(["backend-error", "catalog-unknown", "portable-unknown"] as const)(
    "explains a local Skill read failure on resume from %s",
    async (scenario) => {
      const user = userEvent.setup();
      const resume = vi.fn().mockRejectedValue(
        new RemoteContractError(
          {
            requestId: "req-local-skill",
            ...(scenario === "backend-error"
              ? {
                  code: "workflow_local_skill_read_failed" as const,
                  params: {
                    nodeId: "agent-1",
                    nodeTitle: "评审节点",
                    localSkillName: "review",
                  },
                }
              : {
                  code: "workflow_skill_not_found" as const,
                  params: {
                    nodeId: "agent-1",
                    nodeTitle: "评审节点",
                    skillId:
                      scenario === "portable-unknown"
                        ? "local:review"
                        : "old-local-uuid",
                    localSkillName: "review",
                  },
                }),
          },
          "resumeWorkflowRunFromFailure",
        ),
      );
      const { onResumed, runtime } = renderDialog(
        PREVIEW,
        resume,
        undefined,
        async () => ({
          skills:
            scenario === "backend-error"
              ? []
              : [
                  {
                    id: "old-local-uuid",
                    namespace: "local",
                    name: "review",
                    description: "",
                    source: { kind: "local" },
                    availability: "unknown",
                  },
                ],
          storageRootReachable: true,
        }),
      );
      await screen.findByText(/节点 c：/);
      const dialog = screen.getByRole("alertdialog");
      await user.click(
        within(dialog).getByRole("button", { name: "从失败处继续" }),
      );
      expect(
        await screen.findByText(
          "节点「评审节点」需要的本地 Skill「review」读取失败。请检查磁盘或权限，恢复读取后再重试。",
        ),
      ).toBeInTheDocument();
      expect(screen.getByRole("alert")).not.toHaveTextContent(
        /重新导入|不可用|安装/,
      );
      expect(screen.queryByText(/old-local-uuid/)).not.toBeInTheDocument();
      expect(
        screen.queryByRole("button", { name: "前往编辑器" }),
      ).not.toBeInTheDocument();
      expect(onResumed).not.toHaveBeenCalled();
      runtime.dispose();
    },
  );

  it("renders the preview summary with M/N/K computed from the mocked preview", async () => {
    const { runtime } = renderDialog(PREVIEW);
    expect(
      await screen.findByText(
        "节点 c：节点记录改动 2 个文件；自检查点以来共 3 个变化，其中 1 个不在节点记录里（可能是失败后手工改的）",
      ),
    ).toBeInTheDocument();
    runtime.dispose();
  });

  it("disables the checkpoint option and shows the unavailability reason", async () => {
    const { runtime } = renderDialog({
      ...PREVIEW,
      checkpointAvailable: false,
      checkpointUnavailableReason: "siblings_ran_after_checkpoint",
    });
    expect(
      await screen.findByText(
        "检查点之后有其他节点跑过，整体回滚会抹掉它们的成果",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("radio", { name: /整体回滚到检查点/ }),
    ).toHaveAttribute("aria-disabled", "true");
    runtime.dispose();
  });

  it("disables node-file rollback when a parked candidate may contain a sibling's work", async () => {
    const { runtime } = renderDialog({
      ...PREVIEW,
      nodeFilesAvailable: false,
      nodeFilesUnavailableReason: "ambiguous_parallel_file_changes",
    });
    expect(
      await screen.findByText(
        "阻塞节点的文件改动可能包含并行节点或其他运行的成果，无法安全地按节点回滚",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("radio", { name: /只回滚失败节点改过的文件/ }),
    ).toHaveAttribute("aria-disabled", "true");
    runtime.dispose();
  });

  it("explains why an unordered checkpoint prevents whole-worktree rollback", async () => {
    const { runtime } = renderDialog({
      ...PREVIEW,
      checkpointAvailable: false,
      checkpointUnavailableReason: "ambiguous_checkpoint_order",
    });
    expect(
      await screen.findByText(
        "无法可靠确定并行节点最早的检查点，整体回滚可能恢复到中间版本",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("radio", { name: /整体回滚到检查点/ }),
    ).toHaveAttribute("aria-disabled", "true");
    expect(
      screen.getByRole("radio", { name: /只回滚失败节点改过的文件/ }),
    ).not.toHaveAttribute("aria-disabled", "true");
    runtime.dispose();
  });

  it("submits node_files when that option is chosen", async () => {
    const user = userEvent.setup();
    const { resumeFromFailure, onResumed, runtime } = renderDialog(PREVIEW);
    await screen.findByText(/节点 c：/);
    await user.click(
      screen.getByRole("radio", { name: /只回滚失败节点改过的文件/ }),
    );
    expect(screen.getByText("恢复 f1")).toBeInTheDocument();
    expect(screen.getByText("删除 f2")).toBeInTheDocument();
    const dialog = screen.getByRole("alertdialog");
    await user.click(
      within(dialog).getByRole("button", { name: "从失败处继续" }),
    );
    await waitFor(() => {
      expect(resumeFromFailure).toHaveBeenCalledTimes(1);
    });
    expect(resumeFromFailure.mock.calls[0]?.[0]).toEqual({
      runId: "run-1",
      rollback: "node_files",
      rollbackConfirmation: "node-confirmation",
    });
    expect(onResumed).toHaveBeenCalledTimes(1);
    runtime.dispose();
  });

  it("explains a refused backup and lets the user choose Keep", async () => {
    const user = userEvent.setup();
    const resume = vi.fn().mockRejectedValueOnce(
      new RemoteContractError({
        requestId: "backup-failure",
        code: "internal_error",
        params: {
          unbackedPath: "private.env",
          unbackedReason: "transformed_bytes",
        },
      }, "resumeWorkflowRunFromFailure"),
    ).mockResolvedValueOnce({ preRollbackCheckpoint: null });
    const { onResumed, runtime } = renderDialog(PREVIEW, resume);
    await screen.findByText(/节点 c：/);
    await user.click(
      screen.getByRole("radio", { name: /只回滚失败节点改过的文件/ }),
    );
    const dialog = screen.getByRole("alertdialog");
    await user.click(
      within(dialog).getByRole("button", { name: "从失败处继续" }),
    );
    expect(
      await screen.findByText(
        /回滚前无法完整备份 private.env.*Git 过滤器.*保留现状续跑/,
      ),
    ).toBeInTheDocument();
    expect(onResumed).not.toHaveBeenCalled();
    await user.click(screen.getByRole("radio", { name: /保留现状/ }));
    await user.click(
      within(dialog).getByRole("button", { name: "从失败处继续" }),
    );
    await waitFor(() => expect(resume).toHaveBeenCalledTimes(2));
    expect(resume.mock.calls[1]?.[0]).toEqual({
      runId: "run-1",
      rollback: "keep",
    });
    expect(onResumed).toHaveBeenCalledTimes(1);
    runtime.dispose();
  });

  it("identifies an unsupported path in an unavailable rollback preview", async () => {
    const { runtime } = renderDialog({
      ...PREVIEW,
      checkpointAvailable: false,
      checkpointUnavailableReason: "files_unconfirmed",
      checkpointUnbackedPath: "linked.txt",
      checkpointConfirmation: undefined,
    });
    expect(
      await screen.findByText(
        /回滚前无法完整备份 linked.txt.*链接无法安全处理/,
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: /保留现状/, checked: true })).not
      .toHaveAttribute("aria-disabled", "true");
    runtime.dispose();
  });

  it("explains the Git recovery capability and preserves the Keep action", async () => {
    const user = userEvent.setup();
    const resume = vi.fn().mockRejectedValueOnce(
      new RemoteContractError({
        requestId: "old-git",
        code: "workflow_recovery_git_unsupported",
        params: {
          gitVersion: "2.34.1",
          minimumVersion: "2.41",
          path: ".gitattributes",
        },
      }, "resumeWorkflowRunFromFailure"),
    ).mockResolvedValueOnce({ preRollbackCheckpoint: null });
    const { onResumed, runtime } = renderDialog(PREVIEW, resume);
    await screen.findByText(/节点 c：/);
    await user.click(
      screen.getByRole("radio", { name: /只回滚失败节点改过的文件/ }),
    );
    const dialog = screen.getByRole("alertdialog");
    await user.click(
      within(dialog).getByRole("button", { name: "从失败处继续" }),
    );
    expect(
      await screen.findByText(/Git（2\.34\.1）.*Git 2\.41.*\.gitattributes/),
    ).toBeInTheDocument();
    expect(onResumed).not.toHaveBeenCalled();
    await user.click(screen.getByRole("radio", { name: /保留现状/ }));
    await user.click(
      within(dialog).getByRole("button", { name: "从失败处继续" }),
    );
    await waitFor(() => expect(resume).toHaveBeenCalledTimes(2));
    expect(resume.mock.calls[1]?.[0]).toEqual({
      runId: "run-1",
      rollback: "keep",
    });
    expect(onResumed).toHaveBeenCalledTimes(1);
    runtime.dispose();
  });

  it("submits keep by default", async () => {
    const user = userEvent.setup();
    const { resumeFromFailure, runtime } = renderDialog(PREVIEW);
    await screen.findByText(/节点 c：/);
    const dialog = screen.getByRole("alertdialog");
    await user.click(
      within(dialog).getByRole("button", { name: "从失败处继续" }),
    );
    await waitFor(() => {
      expect(resumeFromFailure).toHaveBeenCalledTimes(1);
    });
    expect(resumeFromFailure.mock.calls[0]?.[0]).toEqual({
      runId: "run-1",
      rollback: "keep",
    });
    runtime.dispose();
  });

  it("shows the version checkbox only when the preview carries a different published snapshot", async () => {
    const { runtime } = renderDialog(PREVIEW);
    await screen.findByText(/节点 c：/);
    expect(screen.queryByText(/改用当前发布版本/)).not.toBeInTheDocument();
    runtime.dispose();

    const { runtime: withPublished } = renderDialog({
      ...PREVIEW,
      publishedSnapshotId: "snap-2",
      publishedSnapshotVersion: "v2",
      publishedSnapshotSwitchable: true,
    });
    expect(
      await screen.findByText("改用当前发布版本 v2 续跑（当前运行用的是 v1）"),
    ).toBeInTheDocument();
    withPublished.dispose();
  });

  it.each([
    ["node_missing:b", "新版本删掉了节点 b"],
    [
      "failed_handled_requires_v3",
      "此运行包含已处理失败的历史记录，只能切换到 v3 快照",
    ],
    ["snapshot_resume_changed", "运行或快照在预检后发生变化，请重新预览"],
  ])(
    "disables the version checkbox and shows the mapped reason %s",
    async (reason, message) => {
      const { runtime } = renderDialog({
        ...PREVIEW,
        publishedSnapshotId: "snap-2",
        publishedSnapshotVersion: "v2",
        publishedSnapshotSwitchable: false,
        publishedSnapshotIncompatibleReason: reason,
      });
      expect(await screen.findByText(message)).toBeInTheDocument();
      expect(screen.getByRole("checkbox")).toHaveAttribute(
        "aria-disabled",
        "true",
      );
      runtime.dispose();
    },
  );

  it.each([
    {
      locale: "zh-CN",
      message:
        "节点 lint 在本次运行中通过失败分支处理了错误。新版本已关闭该分支，你可以用原版本续跑。",
      resumeLabel: "从失败处继续",
    },
    {
      locale: "en-US",
      message:
        "Node lint handled a failure through its failure branch in this run. The new version disables that branch. You can resume with the original version.",
      resumeLabel: "Resume from failure",
    },
  ])(
    "explains a removed failure branch in $locale and allows resuming the original version",
    async ({ locale, message, resumeLabel }) => {
      await appI18n.changeLanguage(locale);
      const user = userEvent.setup();
      const { resumeFromFailure, runtime } = renderDialog({
        ...PREVIEW,
        publishedSnapshotId: "snap-2",
        publishedSnapshotVersion: "v2",
        publishedSnapshotIncompatibleReason: "failure_route_removed:lint",
      });
      expect(await screen.findByText(message)).toBeInTheDocument();
      const checkbox = screen.getByRole("checkbox");
      expect(checkbox).toHaveAttribute("aria-disabled", "true");
      await user.click(checkbox);
      expect(checkbox).not.toBeChecked();
      await user.click(screen.getByRole("button", { name: resumeLabel }));
      await waitFor(() => {
        expect(resumeFromFailure).toHaveBeenCalledTimes(1);
      });
      expect(resumeFromFailure.mock.calls[0]?.[0]).toEqual({
        runId: "run-1",
        rollback: "keep",
      });
      runtime.dispose();
    },
  );

  it("submits snapshotId when the published-version checkbox is checked", async () => {
    const user = userEvent.setup();
    const { resumeFromFailure, runtime } = renderDialog({
      ...PREVIEW,
      publishedSnapshotId: "snap-2",
      publishedSnapshotVersion: "v2",
      publishedSnapshotSwitchable: true,
    });
    await screen.findByText("改用当前发布版本 v2 续跑（当前运行用的是 v1）");
    await user.click(screen.getByRole("checkbox"));
    expect(screen.getByRole("status")).toHaveTextContent("配置修改将不再生效");
    const dialog = screen.getByRole("alertdialog");
    await user.click(
      within(dialog).getByRole("button", { name: "从失败处继续" }),
    );
    await waitFor(() => {
      expect(resumeFromFailure).toHaveBeenCalledTimes(1);
    });
    expect(resumeFromFailure.mock.calls[0]?.[0]).toEqual({
      runId: "run-1",
      rollback: "keep",
      snapshotId: "snap-2",
    });
    runtime.dispose();
  });

  it("announces the iteration composite as the restart unit", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    const compositePreview: PreviewWorkflowRunResumeResponse = {
      ...PREVIEW,
      failedNodes: [
        {
          nodeId: "fix",
          nodeRunId: "nr-fix-1",
          startedAt: 40n,
          checkpoint: "abc",
          checkpointError: null,
          nodeFileChanges: [],
          changedSinceCheckpoint: [],
          resumeUnitNodeId: "iter",
        },
      ],
      nodeFilesAvailable: false,
      nodeFilesUnavailableReason: "composite_region",
    };
    const { resumeFromFailure, onResumed, runtime } = renderDialog(
      compositePreview,
    );
    expect(
      await screen.findByText("迭代节点「iter」将从第一轮重新开始"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "失败发生在迭代节点内部，只能保留现状或整体回滚到迭代开始前的检查点",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("radio", { name: /只回滚失败节点改过的文件/ }),
    ).toHaveAttribute("aria-disabled", "true");
    const dialog = screen.getByRole("alertdialog");
    await user.click(
      within(dialog).getByRole("button", { name: "从失败处继续" }),
    );
    await waitFor(() => {
      expect(resumeFromFailure).toHaveBeenCalledTimes(1);
    });
    expect(resumeFromFailure.mock.calls[0]?.[0]).toEqual({
      runId: "run-1",
      rollback: "keep",
    });
    expect(onResumed).toHaveBeenCalledTimes(1);
    runtime.dispose();
  });

  it.each([...RESUME_ROLLBACK_UNAVAILABLE_REASONS])(
    "disables node_files and checkpoint with translated reason %s",
    async (reason) => {
      const expected = rollbackUnavailableReasonText(
        reason,
        appI18n.t.bind(appI18n),
      );
      expect(expected).toBeTruthy();
      const { runtime } = renderDialog({
        ...PREVIEW,
        nodeFilesAvailable: false,
        nodeFilesUnavailableReason: reason,
        checkpointAvailable: false,
        checkpointUnavailableReason: reason,
      });
      expect(await screen.findAllByText(expected!)).not.toHaveLength(0);
      expect(
        screen.getByRole("radio", { name: /只回滚失败节点改过的文件/ }),
      ).toHaveAttribute("aria-disabled", "true");
      expect(
        screen.getByRole("radio", { name: /整体回滚到检查点/ }),
      ).toHaveAttribute("aria-disabled", "true");
      runtime.dispose();
    },
  );

  it("has rollback-unavailable reason keys in both locales", () => {
    for (const locale of ["zh-CN", "en-US"] as const) {
      const table = translationResources[locale];
      for (const reason of RESUME_ROLLBACK_UNAVAILABLE_REASONS) {
        const key = ROLLBACK_UNAVAILABLE_KEYS[reason];
        const value = table[key];
        expect(value, `${locale} ${key}`).toEqual(expect.any(String));
        expect(value.length, `${locale} ${key}`).toBeGreaterThan(0);
      }
    }
  });

  it("has errorKind and errorHint entries for every NodeFailureKind in both locales", () => {
    for (const locale of ["zh-CN", "en-US"] as const) {
      const table = translationResources[locale] as Record<string, string>;
      for (const kind of NODE_FAILURE_KINDS) {
        for (
          const prefix of [
            "workflowRun.errorKind",
            "workflowRun.errorHint",
          ]
        ) {
          const key = `${prefix}.${kind}`;
          expect(table[key], `${locale} ${key}`).toEqual(expect.any(String));
          expect(table[key]?.length, `${locale} ${key}`).toBeGreaterThan(0);
        }
      }
    }
  });

  it("surfaces workflow_run_not_resumable and keeps the dialog open", async () => {
    const user = userEvent.setup();
    const { onOpenChange, runtime } = renderDialog(
      PREVIEW,
      vi.fn(async () => {
        throw new RemoteContractError(
          {
            code: "workflow_run_not_resumable",
            params: {},
            requestId: "550e8400-e29b-41d4-a716-446655440000",
          },
          null,
        );
      }),
    );
    await screen.findByText(/节点 c：/);
    const dialog = screen.getByRole("alertdialog");
    await user.click(
      within(dialog).getByRole("button", { name: "从失败处继续" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "该工作流运行当前无法从失败处继续。",
    );
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(onOpenChange).not.toHaveBeenCalledWith(false);
    runtime.dispose();
  });

  it.each([
    {
      reason: "node_missing:b",
      message: "新版本与本次运行不兼容，无法换版本续跑：node_missing:b",
    },
    {
      reason: "failure_route_removed:lint",
      message:
        "节点 lint 在本次运行中通过失败分支处理了错误。新版本已关闭该分支，你可以用原版本续跑。",
    },
  ])(
    "surfaces an incompatible snapshot ($reason) and keeps the dialog open",
    async ({ reason, message }) => {
      const user = userEvent.setup();
      const { onOpenChange, runtime } = renderDialog(
        {
          ...PREVIEW,
          publishedSnapshotId: "snap-2",
          publishedSnapshotVersion: "v2",
          publishedSnapshotSwitchable: true,
        },
        vi.fn(async () => {
          throw new RemoteContractError(
            {
              code: "workflow_snapshot_incompatible_with_resume",
              params: { reason },
              requestId: "550e8400-e29b-41d4-a716-446655440001",
            },
            null,
          );
        }),
      );
      await screen.findByText("改用当前发布版本 v2 续跑（当前运行用的是 v1）");
      await user.click(screen.getByRole("checkbox"));
      const dialog = screen.getByRole("alertdialog");
      await user.click(
        within(dialog).getByRole("button", { name: "从失败处继续" }),
      );
      expect(await screen.findByRole("alert")).toHaveTextContent(message);
      expect(screen.getByRole("alertdialog")).toBeInTheDocument();
      expect(onOpenChange).not.toHaveBeenCalledWith(false);
      runtime.dispose();
    },
  );

  it("surfaces workflow_script_interpreter_not_found with node and runtime details and keeps the dialog open", async () => {
    const user = userEvent.setup();
    const { onOpenChange, runtime } = renderDialog(
      PREVIEW,
      vi.fn(async () => {
        throw new RemoteContractError(
          {
            code: "workflow_script_interpreter_not_found",
            params: {
              nodeId: "lint",
              nodeTitle: "代码检查",
              runtime: "python",
            },
            requestId: "550e8400-e29b-41d4-a716-446655440002",
          },
          null,
        );
      }),
    );
    await screen.findByText(/节点 c：/);
    const dialog = screen.getByRole("alertdialog");
    await user.click(
      within(dialog).getByRole("button", { name: "从失败处继续" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "节点「代码检查」需要的 Python 脚本解释器未安装或不在 PATH 中，请安装并配置后再重试。",
    );
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(onOpenChange).not.toHaveBeenCalledWith(false);
    runtime.dispose();
  });
});

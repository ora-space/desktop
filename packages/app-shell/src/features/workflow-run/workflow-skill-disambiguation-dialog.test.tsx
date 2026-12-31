import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import { RemoteContractError } from "@ora/contracts";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { useWorkflowEditorStore } from "../workflow-editor/workflow-editor-store";
import { useUiStore } from "../../state/stores/ui-store";
import { RunWorkflowDialog } from "./run-workflow-dialog";

void appI18n;

afterEach(() => {
  act(() => {
    useWorkflowEditorStore.getState().registerActions(null);
    useWorkflowEditorStore.getState().setSelectedWorkflowId(null);
    useWorkflowEditorStore.setState({ nodeFocusRequest: null });
    useUiStore.getState().setWorkflowEditorOpen(false);
  });
});

function renderRunDialog(configure: (handlers: TestHandlers) => void) {
  const snapshot = {
    id: "snap-v1",
    workflowId: "wf-1",
    version: "v1",
    graph: "{}",
    createdAt: 1n,
    updatedAt: null,
  };
  const handlers: TestHandlers = {
    getWorkflow: async () => ({
      workflow: {
        id: "wf-1",
        namespace: "local",
        name: "发布流程",
        publishedSnapshotId: snapshot.id,
        createdAt: 1n,
        updatedAt: 1n,
      },
      draft: { ...snapshot, id: "draft-1", version: "draft" },
      published: snapshot,
    }),
  };
  configure(handlers);
  const client = createTestClient(handlers);
  const queryClient = createTestQueryClient();
  const Wrapper = createHookWrapper(
    client,
    queryClient,
    createChatStore(client.session),
  );
  const onOpenChange = vi.fn();

  render(
    <Wrapper>
      <AppI18nProvider>
        <RunWorkflowDialog
          open
          workflow={{ id: "wf-1", name: "发布流程" }}
          target={{ projectId: "proj-1", workspaceId: "ws-1" }}
          onOpenChange={onOpenChange}
        />
      </AppI18nProvider>
    </Wrapper>,
  );

  return { onOpenChange, queryClient };
}

describe("workflow skill disambiguation on run creation", () => {
  it("opens one dialog for all ambiguous groups, disables unavailable candidates, coordinates editor, and reuses published snapshot on start retry", async () => {
    const user = userEvent.setup();
    const saveDraft = vi.fn(async () => true);
    const selectWorkflow = vi.fn(async () => {});
    const unexpected = async () => {
      throw new Error("Unexpected editor operation");
    };
    act(() => {
      useWorkflowEditorStore.getState().registerActions({
        select: selectWorkflow,
        create: unexpected,
        copy: unexpected,
        rename: unexpected,
        delete: unexpected,
        openImport: unexpected,
        exportFile: unexpected,
        saveDraft,
        leave: unexpected,
      });
    });

    let createAttempts = 0;
    const createWorkflowRun = vi.fn(async (req) => {
      createAttempts += 1;
      if (createAttempts === 1) {
        throw new RemoteContractError(
          {
            requestId: "req-1",
            code: "workflow_skill_ambiguous",
            params: {
              nodeId: "agent-1",
              nodeTitle: "评审节点",
              skillRef: "review",
              candidates: ["local-review (local)", "plugin:official/p:review"],
            },
          },
          "createWorkflowRun",
        );
      }
      if (createAttempts === 2) {
        // Simulate publish succeeding while starting the run fails transiently.
        throw new RemoteContractError(
          {
            requestId: "req-2",
            code: "internal_error",
            params: {},
          },
          "createWorkflowRun",
        );
      }
      return {
        run: {
          id: "run-new",
          workspaceId: req.workspaceId,
          workflowId: req.workflowId,
          snapshotId: req.snapshotId ?? "snap-v2",
          name: req.name ?? "发布流程",
          status: "pending" as const,
          state: null,
          input: null,
          output: null,
          error: null,
          startedAt: null,
          finishedAt: null,
          createdAt: 10n,
          updatedAt: 10n,
        },
      };
    });

    const inspectWorkflowSkillAmbiguities = vi.fn(async () => ({
      snapshotId: "snap-v1",
      isCurrentPublished: true,
      draftMatchesPublished: true,
      blockingNodes: [],
      staleLocalSkills: [],
      groups: [
        {
          groupKey: "review",
          displayName: "review",
          oldReferences: ["review", "legacy:Review"],
          affectedNodes: [{ nodeId: "agent-1", nodeTitle: "评审节点" }],
          candidates: [
            {
              catalogSkillId: "local-review",
              name: "review",
              source: { kind: "local" as const },
              availability: "available" as const,
              targetReference: "local:review",
            },
            {
              catalogSkillId: "plugin:official/p:review",
              name: "review",
              source: {
                kind: "plugin" as const,
                pluginId: "official/p",
                origin: { kind: "official" as const },
              },
              availability: "unavailable" as const,
              targetReference: "plugin:official/p:review",
            },
          ],
        },
      ],
    }));

    const rewriteWorkflowSkillReferences = vi.fn(async () => ({
      status: "published" as const,
      snapshot: {
        id: "snap-v2",
        workflowId: "wf-1",
        version: "v2",
        graph: "{}",
        createdAt: 20n,
        updatedAt: null,
      },
      errorCode: null,
      errorMessage: null,
    }));

    const { onOpenChange } = renderRunDialog((handlers) => {
      handlers.createWorkflowRun = createWorkflowRun;
      handlers.inspectWorkflowSkillAmbiguities =
        inspectWorkflowSkillAmbiguities;
      handlers.rewriteWorkflowSkillReferences = rewriteWorkflowSkillReferences;
    });

    await user.click(screen.getByRole("button", { name: "创建运行" }));

    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent("工作流存在同名 Skill 歧义");
    expect(dialog).toHaveTextContent("涉及 1 个节点：评审节点");

    const radios = within(dialog).getAllByRole("radio");
    expect(radios).toHaveLength(2);
    expect(radios[0]).toBeEnabled();
    expect(radios[1]).toBeDisabled();
    expect(within(dialog).getByText("不可用")).toBeInTheDocument();

    const confirmBtn = within(dialog).getByRole("button", {
      name: "改写并发布后创建运行",
    });
    expect(confirmBtn).toBeDisabled();

    await user.click(radios[0]!);
    expect(confirmBtn).toBeEnabled();
    await user.click(confirmBtn);

    // First post-publish start fails; dialog keeps published snapshot ID and shows retry button.
    expect(
      await within(dialog).findByText(/新版本已发布，但创建运行失败/),
    ).toBeInTheDocument();
    expect(saveDraft).toHaveBeenCalledWith("wf-1");
    expect(rewriteWorkflowSkillReferences).toHaveBeenCalledTimes(1);
    expect(rewriteWorkflowSkillReferences).toHaveBeenCalledWith(
      {
        workflowId: "wf-1",
        expectedPublishedSnapshotId: "snap-v1",
        replacements: [
          { oldReference: "review", newReference: "local:review" },
          { oldReference: "legacy:Review", newReference: "local:review" },
        ],
        validation: "full_skill_preflight",
      },
      undefined,
    );
    expect(createWorkflowRun).toHaveBeenLastCalledWith(
      expect.objectContaining({ snapshotId: "snap-v2" }),
      undefined,
    );

    // Retrying reuses snap-v2 and does NOT call rewriteWorkflowSkillReferences a second time.
    await user.click(
      within(dialog).getByRole("button", { name: "使用已发布新版本重试" }),
    );
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(rewriteWorkflowSkillReferences).toHaveBeenCalledTimes(1);
    expect(createWorkflowRun).toHaveBeenCalledTimes(3);
    expect(createWorkflowRun).toHaveBeenLastCalledWith(
      expect.objectContaining({ snapshotId: "snap-v2" }),
      undefined,
    );
  });

  it("guides user to the editor instead of auto-publishing when the draft has unpublished edits", async () => {
    const user = userEvent.setup();
    renderRunDialog((handlers) => {
      handlers.createWorkflowRun = async () => {
        throw new RemoteContractError(
          {
            requestId: "req-3",
            code: "workflow_skill_ambiguous",
            params: {
              nodeId: "agent-1",
              nodeTitle: "评审节点",
              skillRef: "review",
              candidates: [],
            },
          },
          "createWorkflowRun",
        );
      };
      handlers.inspectWorkflowSkillAmbiguities = async () => ({
        snapshotId: "snap-v1",
        isCurrentPublished: true,
        draftMatchesPublished: false,
        blockingNodes: [],
        staleLocalSkills: [],
        groups: [
          {
            groupKey: "review",
            displayName: "review",
            oldReferences: ["review"],
            affectedNodes: [{ nodeId: "agent-1", nodeTitle: "评审节点" }],
            candidates: [
              {
                catalogSkillId: "local-review",
                name: "review",
                source: { kind: "local" as const },
                availability: "available" as const,
                targetReference: "local:review",
              },
            ],
          },
        ],
      });
    });

    await user.click(screen.getByRole("button", { name: "创建运行" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent(/当前草稿存在未发布改动/);
    expect(
      within(dialog).queryByRole("button", { name: "改写并发布后创建运行" }),
    ).not.toBeInTheDocument();

    await user.click(
      within(dialog).getByRole("button", { name: "前往编辑器" }),
    );
    await waitFor(() =>
      expect(useWorkflowEditorStore.getState().selectedWorkflowId).toBe("wf-1"),
    );
    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
    expect(useWorkflowEditorStore.getState().nodeFocusRequest).toEqual({
      workflowId: "wf-1",
      nodeIds: ["agent-1"],
    });
  });
  it("retries the original snapshot without rewriting when the second scan finds no ambiguity", async () => {
    const user = userEvent.setup();
    const createWorkflowRun = vi
      .fn<NonNullable<TestHandlers["createWorkflowRun"]>>()
      .mockRejectedValueOnce(
        new RemoteContractError(
          {
            requestId: "req-race",
            code: "workflow_skill_ambiguous",
            params: {
              nodeId: "agent-1",
              nodeTitle: "Review",
              skillRef: "review",
              candidates: [],
            },
          },
          "createWorkflowRun",
        ),
      )
      .mockImplementation(async (req) => ({
        run: {
          id: "run",
          workspaceId: req.workspaceId,
          workflowId: req.workflowId,
          snapshotId: req.snapshotId ?? "snap-v1",
          name: "发布流程",
          status: "pending",
          state: null,
          input: null,
          output: null,
          error: null,
          startedAt: null,
          finishedAt: null,
          createdAt: 10n,
          updatedAt: 10n,
        },
      }));
    const rewrite = vi.fn();
    const inspect = vi.fn<
      NonNullable<TestHandlers["inspectWorkflowSkillAmbiguities"]>
    >(async (request) => ({
      snapshotId: request.snapshotId ?? "different-published",
      isCurrentPublished: false,
      draftMatchesPublished: true,
      groups: [],
      blockingNodes: [],
      staleLocalSkills: [],
    }));
    const { onOpenChange } = renderRunDialog((handlers) => {
      handlers.createWorkflowRun = createWorkflowRun;
      handlers.inspectWorkflowSkillAmbiguities = inspect;
      handlers.rewriteWorkflowSkillReferences = rewrite;
    });
    await user.click(screen.getByRole("button", { name: "创建运行" }));
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(createWorkflowRun).toHaveBeenCalledTimes(2);
    expect(inspect).toHaveBeenCalledWith(
      { workflowId: "wf-1", snapshotId: "snap-v1" },
      undefined,
    );
    expect(createWorkflowRun).toHaveBeenNthCalledWith(
      1,
      expect.objectContaining({ snapshotId: "snap-v1" }),
      undefined,
    );
    expect(createWorkflowRun).toHaveBeenLastCalledWith(
      expect.objectContaining({ snapshotId: "snap-v1" }),
      undefined,
    );
    expect(rewrite).not.toHaveBeenCalled();
    expect(
      screen.queryByText("工作流存在同名 Skill 歧义"),
    ).not.toBeInTheDocument();
  });

  it("guides to all editor nodes in a mixed blocking and resolvable ambiguity without rewriting", async () => {
    const user = userEvent.setup();
    const rewrite = vi.fn();
    renderRunDialog((handlers) => {
      handlers.createWorkflowRun = async () => {
        throw new RemoteContractError(
          {
            requestId: "req-blocked",
            code: "workflow_skill_ambiguous",
            params: {
              nodeId: "agent-1",
              nodeTitle: "评审节点",
              skillRef: "official/multiple",
              candidates: [],
            },
          },
          "createWorkflowRun",
        );
      };
      handlers.inspectWorkflowSkillAmbiguities = async () => ({
        snapshotId: "snap-v1",
        isCurrentPublished: true,
        draftMatchesPublished: true,
        groups: [
          {
            groupKey: "review",
            displayName: "review",
            oldReferences: ["review"],
            affectedNodes: [{ nodeId: "agent-2", nodeTitle: "评审节点" }],
            candidates: [
              {
                catalogSkillId: "local-review",
                name: "review",
                source: { kind: "local" },
                availability: "available",
                targetReference: "local:review",
              },
            ],
          },
          {
            groupKey: "deploy",
            displayName: "deploy",
            oldReferences: ["deploy"],
            affectedNodes: [{ nodeId: "agent-3", nodeTitle: "部署节点" }],
            candidates: [
              {
                catalogSkillId: "local-deploy",
                name: "deploy",
                source: { kind: "local" },
                availability: "unavailable",
                targetReference: "local:deploy",
              },
            ],
          },
        ],
        blockingNodes: [{ nodeId: "agent-1", nodeTitle: "评审节点" }],
        staleLocalSkills: [],
      });
      handlers.rewriteWorkflowSkillReferences = rewrite;
    });
    await user.click(screen.getByRole("button", { name: "创建运行" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "包含多个 Skill 的插件",
    );
    expect(screen.getByRole("alert")).toHaveTextContent("没有可用候选");
    expect(
      screen.queryByText("工作流存在同名 Skill 歧义"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "前往编辑器" }),
    ).toBeInTheDocument();
    expect(rewrite).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "前往编辑器" }));
    expect(useWorkflowEditorStore.getState().nodeFocusRequest).toEqual({
      workflowId: "wf-1",
      nodeIds: ["agent-1", "agent-2", "agent-3"],
    });
  });
  it("does not open source selection when an ambiguity group has no available candidate", async () => {
    const user = userEvent.setup();
    const rewrite = vi.fn();
    renderRunDialog((handlers) => {
      handlers.createWorkflowRun = async () => {
        throw new RemoteContractError(
          {
            requestId: "req-unavailable",
            code: "workflow_skill_ambiguous",
            params: {
              nodeId: "agent-1",
              nodeTitle: "评审节点",
              skillRef: "review",
              candidates: [],
            },
          },
          "createWorkflowRun",
        );
      };
      handlers.inspectWorkflowSkillAmbiguities = async () => ({
        snapshotId: "snap-v1",
        isCurrentPublished: true,
        draftMatchesPublished: true,
        blockingNodes: [],
        staleLocalSkills: [],
        groups: [
          {
            groupKey: "review",
            displayName: "review",
            oldReferences: ["review"],
            affectedNodes: [{ nodeId: "agent-1", nodeTitle: "评审节点" }],
            candidates: [
              {
                catalogSkillId: "local-review",
                name: "review",
                source: { kind: "local" },
                availability: "unavailable",
                targetReference: "local:review",
              },
            ],
          },
        ],
      });
      handlers.rewriteWorkflowSkillReferences = rewrite;
    });
    await user.click(screen.getByRole("button", { name: "创建运行" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("没有可用候选");
    expect(
      screen.queryByText("工作流存在同名 Skill 歧义"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "前往编辑器" }),
    ).toBeInTheDocument();
    expect(rewrite).not.toHaveBeenCalled();
  });
  it("ignores an ambiguity inspection that completes after the run dialog is cancelled", async () => {
    const user = userEvent.setup();
    const create = vi.fn(async () => {
      throw new RemoteContractError(
        {
          requestId: "req-cancelled",
          code: "workflow_skill_ambiguous",
          params: {
            nodeId: "agent-1",
            nodeTitle: "评审节点",
            skillRef: "review",
            candidates: [],
          },
        },
        "createWorkflowRun",
      );
    });
    type Inspection = Awaited<
      ReturnType<NonNullable<TestHandlers["inspectWorkflowSkillAmbiguities"]>>
    >;
    let complete: (result: Inspection) => void = () => {
      throw new Error("inspection was not called");
    };
    const inspect = vi.fn(
      () =>
        new Promise<Inspection>((resolve) => {
          complete = resolve;
        }),
    );
    const { onOpenChange } = renderRunDialog((handlers) => {
      handlers.createWorkflowRun = create;
      handlers.inspectWorkflowSkillAmbiguities = inspect;
    });
    await user.click(screen.getByRole("button", { name: "创建运行" }));
    await waitFor(() => expect(inspect).toHaveBeenCalledTimes(1));
    await user.click(screen.getByRole("button", { name: "取消" }));
    expect(onOpenChange).toHaveBeenCalledWith(false);
    await act(async () =>
      complete({
        snapshotId: "snap-v1",
        isCurrentPublished: true,
        draftMatchesPublished: true,
        groups: [],
        blockingNodes: [],
        staleLocalSkills: [],
      }),
    );
    expect(create).toHaveBeenCalledTimes(1);
  });
});

import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import { RemoteContractError } from "@ora/contracts";
import { toast } from "@ora/ui";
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
import { useUiStore } from "../../state/stores/ui-store";
import { useWorkflowEditorStore } from "../workflow-editor/workflow-editor-store";
import { RunWorkflowDialog } from "./run-workflow-dialog";

beforeEach(async () => {
  await appI18n.changeLanguage("zh-CN");
});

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
  const Wrapper = createHookWrapper(
    client,
    createTestQueryClient(),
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
  return { onOpenChange };
}

function staleLocalSkillInspection(overrides: Record<string, unknown> = {}) {
  return {
    snapshotId: "snap-v1",
    isCurrentPublished: true,
    draftMatchesPublished: true,
    groups: [],
    blockingNodes: [],
    staleLocalSkills: [
      {
        oldReference: "old-local-uuid",
        localSkillName: "review",
        affectedNodes: [{ nodeId: "agent-1", nodeTitle: "评审节点" }],
        candidate: {
          catalogSkillId: "new-local-uuid",
          name: "review",
          source: { kind: "local" as const },
          availability: "available" as const,
          targetReference: "local:review",
        },
      },
    ],
    ...overrides,
  };
}

describe("RunWorkflowDialog stale local Skill recovery", () => {
  it("auto-repairs the retired local UUID, publishes, and starts against the new snapshot", async () => {
    const user = userEvent.setup();
    const successToast = vi.spyOn(toast, "success");
    const saveDraft = vi.fn(async () => true);
    const unexpected = async () => {
      throw new Error("Unexpected editor operation");
    };
    act(() => {
      useWorkflowEditorStore.getState().registerActions({
        select: unexpected,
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
    const createWorkflowRun = vi.fn(
      async (request: {
        workspaceId: string;
        workflowId: string;
        snapshotId?: string;
        name?: string;
      }) => {
        createAttempts += 1;
        if (createAttempts === 1) {
          throw new RemoteContractError(
            {
              requestId: "req-missing",
              code: "workflow_skill_not_found",
              params: {
                nodeId: "agent-1",
                nodeTitle: "评审节点",
                skillId: "old-local-uuid",
                localSkillName: "review",
              },
            },
            "createWorkflowRun",
          );
        }
        return {
          run: {
            id: "run-new",
            workspaceId: request.workspaceId,
            workflowId: request.workflowId,
            snapshotId: request.snapshotId ?? "snap-v2",
            name: request.name ?? "发布流程",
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
      },
    );
    const inspect = vi.fn(async () => staleLocalSkillInspection());
    const rewrite = vi.fn<
      NonNullable<TestHandlers["rewriteWorkflowSkillReferences"]>
    >(async () => ({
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
      handlers.inspectWorkflowSkillAmbiguities = inspect;
      handlers.rewriteWorkflowSkillReferences = rewrite;
    });

    await user.click(screen.getByRole("button", { name: "创建运行" }));
    await waitFor(() => {
      expect(createWorkflowRun).toHaveBeenCalledTimes(2);
    });
    expect(saveDraft).toHaveBeenCalledWith("wf-1");
    expect(rewrite.mock.calls[0]?.[0]).toEqual({
      workflowId: "wf-1",
      expectedPublishedSnapshotId: "snap-v1",
      replacements: [
        { oldReference: "old-local-uuid", newReference: "new-local-uuid" },
      ],
      validation: "full_skill_preflight",
    });
    expect(createWorkflowRun.mock.calls.at(-1)?.[0]).toEqual(
      expect.objectContaining({ snapshotId: "snap-v2" }),
    );
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(successToast).toHaveBeenCalledWith(
      "本地 Skill「review」的旧引用已自动更新，并发布新版本。",
    );
    successToast.mockRestore();
  });

  it("does not rewrite or publish when the draft diverged and locates the node in the editor", async () => {
    const user = userEvent.setup();
    const createWorkflowRun = vi.fn(async () => {
      throw new RemoteContractError(
        {
          requestId: "req-missing",
          code: "workflow_skill_not_found",
          params: {
            nodeId: "agent-1",
            nodeTitle: "评审节点",
            skillId: "old-local-uuid",
            localSkillName: "review",
          },
        },
        "createWorkflowRun",
      );
    });
    const rewrite = vi.fn();
    renderRunDialog((handlers) => {
      handlers.createWorkflowRun = createWorkflowRun;
      handlers.rewriteWorkflowSkillReferences = rewrite;
      handlers.inspectWorkflowSkillAmbiguities = async () =>
        staleLocalSkillInspection({ draftMatchesPublished: false });
    });

    await user.click(screen.getByRole("button", { name: "创建运行" }));
    expect(
      await screen.findByText(/当前草稿存在未发布改动/),
    ).toBeInTheDocument();
    expect(rewrite).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "前往编辑器" }));
    await waitFor(() =>
      expect(useWorkflowEditorStore.getState().selectedWorkflowId).toBe("wf-1"),
    );
    expect(useWorkflowEditorStore.getState().nodeFocusRequest).toEqual({
      workflowId: "wf-1",
      nodeIds: ["agent-1"],
    });
    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
  });

  it("shows a non-local missing Skill error without retrying creation", async () => {
    const user = userEvent.setup();
    const createWorkflowRun = vi.fn(async () => {
      throw new RemoteContractError(
        {
          requestId: "req-plugin-missing",
          code: "workflow_skill_not_found",
          params: {
            nodeId: "agent-1",
            nodeTitle: "评审节点",
            skillId: "plugin:official/p:review",
          },
        },
        "createWorkflowRun",
      );
    });
    const inspect = vi.fn(async () =>
      staleLocalSkillInspection({ staleLocalSkills: [] }),
    );
    renderRunDialog((handlers) => {
      handlers.createWorkflowRun = createWorkflowRun;
      handlers.inspectWorkflowSkillAmbiguities = inspect;
    });

    await user.click(screen.getByRole("button", { name: "创建运行" }));
    expect(
      await screen.findByText(/plugin:official\/p:review/),
    ).toBeInTheDocument();
    expect(createWorkflowRun).toHaveBeenCalledTimes(1);
    expect(inspect).toHaveBeenCalledTimes(1);
  });

  it("keeps the original error when the failed Skill is not a stale local binding", async () => {
    const user = userEvent.setup();
    const createWorkflowRun = vi.fn(async () => {
      throw new RemoteContractError(
        {
          requestId: "req-plugin-missing",
          code: "workflow_skill_not_found",
          params: {
            nodeId: "agent-plugin",
            nodeTitle: "插件节点",
            skillId: "plugin:official/p:review",
          },
        },
        "createWorkflowRun",
      );
    });
    const rewrite = vi.fn();
    renderRunDialog((handlers) => {
      handlers.createWorkflowRun = createWorkflowRun;
      handlers.inspectWorkflowSkillAmbiguities = async () =>
        staleLocalSkillInspection();
      handlers.rewriteWorkflowSkillReferences = rewrite;
    });

    await user.click(screen.getByRole("button", { name: "创建运行" }));
    expect(
      await screen.findByText(/plugin:official\/p:review/),
    ).toBeInTheDocument();
    expect(createWorkflowRun).toHaveBeenCalledTimes(1);
    expect(rewrite).not.toHaveBeenCalled();
  });

  it("does not publish when full Skill preflight fails for another missing Skill", async () => {
    const user = userEvent.setup();
    const createWorkflowRun = vi.fn(async () => {
      throw new RemoteContractError(
        {
          requestId: "req-missing",
          code: "workflow_skill_not_found",
          params: {
            nodeId: "agent-1",
            nodeTitle: "评审节点",
            skillId: "old-local-uuid",
            localSkillName: "review",
          },
        },
        "createWorkflowRun",
      );
    });
    const rewrite = vi.fn<
      NonNullable<TestHandlers["rewriteWorkflowSkillReferences"]>
    >(async () => ({
      status: "preflight_failed" as const,
      snapshot: null,
      errorCode: "workflow_skill_not_found",
      errorMessage: "本地没有 Skill「missing」",
    }));
    const { onOpenChange } = renderRunDialog((handlers) => {
      handlers.createWorkflowRun = createWorkflowRun;
      handlers.inspectWorkflowSkillAmbiguities = async () =>
        staleLocalSkillInspection();
      handlers.rewriteWorkflowSkillReferences = rewrite;
    });

    await user.click(screen.getByRole("button", { name: "创建运行" }));
    expect(
      await screen.findByText(/未通过完整技能预检，未写入草稿/),
    ).toHaveTextContent("本地没有 Skill「missing」");
    expect(rewrite.mock.calls[0]?.[0]).toEqual(
      expect.objectContaining({ validation: "full_skill_preflight" }),
    );
    expect(createWorkflowRun).toHaveBeenCalledTimes(1);
    expect(onOpenChange).not.toHaveBeenCalledWith(false);
  });

  it("explains a missing same-named local Skill without showing the stale UUID", async () => {
    const user = userEvent.setup();
    const createWorkflowRun = vi.fn(async () => {
      throw new RemoteContractError(
        {
          requestId: "req-missing",
          code: "workflow_skill_not_found",
          params: {
            nodeId: "agent-1",
            nodeTitle: "评审节点",
            skillId: "old-local-uuid",
            localSkillName: "review",
          },
        },
        "createWorkflowRun",
      );
    });
    const rewrite = vi.fn();
    renderRunDialog((handlers) => {
      handlers.createWorkflowRun = createWorkflowRun;
      handlers.rewriteWorkflowSkillReferences = rewrite;
      handlers.inspectWorkflowSkillAmbiguities = async () =>
        staleLocalSkillInspection({
          staleLocalSkills: [
            {
              oldReference: "old-local-uuid",
              localSkillName: "review",
              affectedNodes: [{ nodeId: "agent-1", nodeTitle: "评审节点" }],
              candidate: null,
            },
          ],
        });
    });

    await user.click(screen.getByRole("button", { name: "创建运行" }));
    const alert = await screen.findByText(/当前没有可用的同名本地 Skill/);
    expect(alert).toHaveTextContent("review");
    expect(screen.queryByText(/old-local-uuid/)).not.toBeInTheDocument();
    expect(rewrite).not.toHaveBeenCalled();
  });

  it("does not auto-repair or open the disambiguation dialog when stale local bindings coexist with ambiguity, and locates all nodes in the editor", async () => {
    const user = userEvent.setup();
    const createWorkflowRun = vi.fn(async () => {
      throw new RemoteContractError(
        {
          requestId: "req-ambiguous",
          code: "workflow_skill_ambiguous",
          params: {
            nodeId: "ambiguous-node",
            nodeTitle: "歧义节点",
            skillRef: "lint",
            candidates: ["local-lint (local)", "plugin:official/p:lint"],
          },
        },
        "createWorkflowRun",
      );
    });
    const rewrite = vi.fn();
    renderRunDialog((handlers) => {
      handlers.createWorkflowRun = createWorkflowRun;
      handlers.inspectWorkflowSkillAmbiguities = async () =>
        staleLocalSkillInspection({
          groups: [
            {
              groupKey: "lint",
              displayName: "lint",
              oldReferences: ["lint"],
              affectedNodes: [{ nodeId: "ambiguous-node", nodeTitle: "歧义节点" }],
              candidates: [
                {
                  catalogSkillId: "local-lint-id",
                  name: "lint",
                  source: { kind: "local" as const },
                  availability: "available" as const,
                  targetReference: "local:lint",
                },
                {
                  catalogSkillId: "plugin:official/p:lint",
                  name: "lint",
                  source: {
                    kind: "plugin" as const,
                    pluginId: "official/p",
                    origin: { kind: "official" as const },
                  },
                  availability: "available" as const,
                  targetReference: "plugin:official/p:lint",
                },
              ],
            },
          ],
        });
      handlers.rewriteWorkflowSkillReferences = rewrite;
    });

    await user.click(screen.getByRole("button", { name: "创建运行" }));
    expect(
      await screen.findByText(/同时存在同名 Skill 歧义与旧版本地 Skill 绑定/),
    ).toBeInTheDocument();
    expect(rewrite).not.toHaveBeenCalled();
    expect(
      screen.queryByText("工作流存在同名 Skill 歧义"),
    ).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "前往编辑器" }));
    await waitFor(() =>
      expect(useWorkflowEditorStore.getState().selectedWorkflowId).toBe("wf-1"),
    );
    expect(useWorkflowEditorStore.getState().nodeFocusRequest).toEqual({
      workflowId: "wf-1",
      nodeIds: ["ambiguous-node", "agent-1"],
    });
  });

  it("does not auto-repair stale local bindings after an ambiguity failure when ambiguity disappeared on re-inspection", async () => {
    const user = userEvent.setup();
    let createAttempts = 0;
    const createWorkflowRun = vi.fn(
      async (request: {
        workspaceId: string;
        workflowId: string;
        snapshotId?: string;
        name?: string;
      }) => {
        createAttempts += 1;
        if (createAttempts === 1) {
          throw new RemoteContractError(
            {
              requestId: "req-ambiguous",
              code: "workflow_skill_ambiguous",
              params: {
                nodeId: "ambiguous-node",
                nodeTitle: "歧义节点",
                skillRef: "lint",
                candidates: ["local-lint (local)", "plugin:official/p:lint"],
              },
            },
            "createWorkflowRun",
          );
        }
        return {
          run: {
            id: "run-new",
            workspaceId: request.workspaceId,
            workflowId: request.workflowId,
            snapshotId: request.snapshotId ?? "snap-v1",
            name: request.name ?? "发布流程",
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
      },
    );
    const rewrite = vi.fn();
    const { onOpenChange } = renderRunDialog((handlers) => {
      handlers.createWorkflowRun = createWorkflowRun;
      handlers.inspectWorkflowSkillAmbiguities = async () =>
        staleLocalSkillInspection();
      handlers.rewriteWorkflowSkillReferences = rewrite;
    });

    await user.click(screen.getByRole("button", { name: "创建运行" }));
    await waitFor(() => {
      expect(createWorkflowRun).toHaveBeenCalledTimes(2);
    });
    expect(createWorkflowRun.mock.calls[1]?.[0]).toEqual(
      expect.objectContaining({ snapshotId: "snap-v1" }),
    );
    expect(rewrite).not.toHaveBeenCalled();
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
  });
});

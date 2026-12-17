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
    useUiStore.getState().setWorkflowEditorOpen(false);
  });
});

function renderRunDialog(configure: (handlers: TestHandlers) => void) {
  const handlers: TestHandlers = {};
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
  });
});

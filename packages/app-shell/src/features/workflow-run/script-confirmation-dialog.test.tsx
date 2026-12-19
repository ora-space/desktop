import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import {
  RemoteContractError,
  type ConfirmWorkflowRunScriptsRequest,
  type PreviewWorkflowRunResumeResponse,
  type PreviewWorkflowRunScriptConfirmationResponse,
} from "@ora/contracts";
import { createMemoryWorkflowRuntime } from "@ora/workflow-runtime/memory";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { appI18n } from "../../i18n/i18n-instance";
import { ScriptConfirmationDialog } from "./script-confirmation-dialog";
import { ResumeRunDialog } from "./resume-run-dialog";

import {
  PREVIEW_WITH_SCRIPTS,
  scriptConfirmationRequired,
} from "./fixtures/script-confirmation";

describe("ScriptConfirmationDialog", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("en-US");
  });

  it.each([undefined, "checkpoint"] as const)("displays script content and confirms the selected operation (%s)", async (rollback) => {
    const user = userEvent.setup();
    const previewScriptConfirmation = vi.fn<
      NonNullable<TestHandlers["previewWorkflowRunScriptConfirmation"]>
    >(async () => ({ ...PREVIEW_WITH_SCRIPTS, ...(rollback ? { resumePlanFingerprint: "plan-reviewed" } : {}) }));
    const confirmScripts = vi.fn<
      (
        request: ConfirmWorkflowRunScriptsRequest,
      ) => Promise<{ confirmedCount: number }>
    >(async () => ({
      confirmedCount: 2,
    }));
    const onConfirmed = vi.fn(async () => {});
    const onOpenChange = vi.fn();

    const handlers: TestHandlers = {
      previewWorkflowRunScriptConfirmation: previewScriptConfirmation,
      confirmWorkflowRunScripts: confirmScripts,
    };
    const client = createTestClient(handlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );

    render(
      <Wrapper>
        <ScriptConfirmationDialog
          open
          runId="run-1"
          intent={rollback ? "resume" : "restart"}
          rollback={rollback}
          onOpenChange={onOpenChange}
          onConfirmed={onConfirmed}
        />
      </Wrapper>,
    );

    expect(await screen.findByText("Transform Data")).toBeInTheDocument();
    expect(previewScriptConfirmation.mock.calls[0]?.[0]).toEqual({
      runId: "run-1",
      intent: rollback ? "resume" : "restart",
      ...(rollback ? { rollback } : {}),
    });
    expect(
      screen.getByText("function main() { return { ok: true }; }"),
    ).toBeInTheDocument();
    expect(screen.getByText("scripts/build.sh")).toBeInTheDocument();
    expect(screen.getByText(/echo hello/)).toBeInTheDocument();
    expect(screen.getByText('"--fast"')).toBeInTheDocument();
    expect(screen.getByText('"two words"')).toBeInTheDocument();
    expect(screen.getByText('"--fast"').closest("ol")).toHaveClass(
      "whitespace-pre-wrap",
      "break-all",
    );
    expect(screen.getByText('payload: ["start","input"]')).toBeInTheDocument();
    expect(
      screen.getByText('payload: ["start","input"]').closest("ul"),
    ).toHaveClass("whitespace-pre-wrap", "break-all");
    expect(
      screen.getByText("Up to 2 retries, with an initial delay of 5 seconds"),
    ).toBeInTheDocument();
    expect(screen.getByText(/"carrier": "local"/)).toBeInTheDocument();

    const confirmButton = screen.getByRole("button", {
      name: "Confirm & Continue",
    });
    expect(confirmButton).toBeEnabled();
    await user.click(confirmButton);

    await waitFor(() => {
      expect(confirmScripts).toHaveBeenCalledTimes(1);
      expect(confirmScripts.mock.calls[0]?.[0]).toEqual({
        runId: "run-1",
        intent: rollback ? "resume" : "restart",
      ...(rollback ? { rollback, resumePlanFingerprint: "plan-reviewed" } : {}),
        confirmations: [
          { nodeId: "s1", fingerprint: "fp-s1-abc" },
          { nodeId: "s2", fingerprint: "fp-s2-def" },
        ],
      });
    });
    await waitFor(() => {
      expect(onConfirmed).toHaveBeenCalledTimes(1);
    expect(onConfirmed).toHaveBeenCalledWith(rollback ? "plan-reviewed" : undefined);
    });
    runtime.dispose();
  });

  it("shows the node, custom environment keys, and resolution when preview fails validation", async () => {
    const client = createTestClient({
      previewWorkflowRunScriptConfirmation: async () => {
        throw new RemoteContractError(
          {
            code: "script_invalid_config",
            params: {
              nodeId: "s1",
              nodeTitle: "Compute",
              keys: ["   ", "APP_MODE"],
            },
            requestId: "550e8400-e29b-41d4-a716-446655440002",
          },
          null,
        );
      },
    });
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    render(
      <Wrapper>
        <ScriptConfirmationDialog
          open
          runId="run-1"
          onOpenChange={vi.fn()}
          onConfirmed={vi.fn()}
        />
      </Wrapper>,
    );

    expect((await screen.findByRole("alert")).textContent).toBe(
      'This workflow was imported or its origin is unknown. Script node “Compute” cannot use custom environment variables "   ", "APP_MODE". Remove them in the editor and pass business parameters through scriptConfig.inputs.',
    );
    expect(
      screen.getByRole("button", { name: "Confirm & Continue" }),
    ).toBeDisabled();
    runtime.dispose();
  });

  it.each([
    ["missing", /Target script file was not found/i],
    [
      "restore_unreviewable",
      /restored content cannot be accurately previewed/i,
    ],
  ] as const)(
    "disables confirm for workspaceFile status %s",
    async (fileStatus, message) => {
      const missingPreview: PreviewWorkflowRunScriptConfirmationResponse = {
        ...PREVIEW_WITH_SCRIPTS,
        scripts: [
          {
            ...PREVIEW_WITH_SCRIPTS.scripts[1]!,
            fileContent: null,
            fileStatus,
            fingerprint: null,
          },
        ],
      };
      const handlers: TestHandlers = {
        previewWorkflowRunScriptConfirmation: vi.fn(async () => missingPreview),
        confirmWorkflowRunScripts: vi.fn(async () => ({ confirmedCount: 0 })),
      };
      const client = createTestClient(handlers);
      const runtime = createMemoryWorkflowRuntime();
      const Wrapper = createHookWrapper(
        client,
        createTestQueryClient(),
        createChatStore(client.session),
        runtime,
      );

      render(
        <Wrapper>
          <ScriptConfirmationDialog
            open
            runId="run-1"
            onOpenChange={vi.fn()}
            onConfirmed={vi.fn()}
          />
        </Wrapper>,
      );

      expect(await screen.findByText(message)).toBeInTheDocument();
      expect(
        screen.getByRole("button", { name: "Confirm & Continue" }),
      ).toBeDisabled();
      runtime.dispose();
    },
  );

  it.each(["preview", "rollback"] as const)("ignores a late preview and confirmation after the %s changes", async (selection) => {
    const user = userEvent.setup();
    let resolveOldPreview!: (
      value: PreviewWorkflowRunScriptConfirmationResponse,
    ) => void;
    const oldPreview =
      new Promise<PreviewWorkflowRunScriptConfirmationResponse>((resolve) => {
        resolveOldPreview = resolve;
      });
    let resolveOldConfirmation!: (value: { confirmedCount: number }) => void;
    const oldConfirmation = new Promise<{ confirmedCount: number }>(
      (resolve) => {
        resolveOldConfirmation = resolve;
      },
    );
    const preview = vi
      .fn<NonNullable<TestHandlers["previewWorkflowRunScriptConfirmation"]>>()
      .mockImplementationOnce(() => oldPreview)
      .mockResolvedValueOnce(PREVIEW_WITH_SCRIPTS)
      .mockResolvedValueOnce({
        ...PREVIEW_WITH_SCRIPTS,
        scripts: [
          {
            ...PREVIEW_WITH_SCRIPTS.scripts[0]!,
            nodeTitle: "Current candidate",
            fingerprint: "current-fp",
          },
        ],
      });
    const confirm = vi
      .fn<NonNullable<TestHandlers["confirmWorkflowRunScripts"]>>()
      .mockImplementationOnce(() => oldConfirmation)
      .mockResolvedValueOnce({ confirmedCount: 1 });
    const client = createTestClient({
      previewWorkflowRunScriptConfirmation: preview,
      confirmWorkflowRunScripts: confirm,
    });
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const onConfirmed = vi.fn();
    const onOpenChange = vi.fn();
    const rollbackModes = {
      first: "keep",
      second: "node_files",
      third: "checkpoint",
    } as const;
    const dialog = (candidate: keyof typeof rollbackModes) => (
      <Wrapper>
        <ScriptConfirmationDialog
          open
          runId="run-1"
          {...(selection === "preview"
            ? { previewId: candidate }
            : { intent: "resume" as const, rollback: rollbackModes[candidate] })}
          onOpenChange={onOpenChange}
          onConfirmed={onConfirmed}
        />
      </Wrapper>
    );
    const view = render(dialog("first"));
    await waitFor(() => expect(preview).toHaveBeenCalledTimes(1));
    view.rerender(dialog("second"));
    await screen.findByText("Transform Data");
    await act(async () => {
      resolveOldPreview({
        ...PREVIEW_WITH_SCRIPTS,
        scripts: [
          { ...PREVIEW_WITH_SCRIPTS.scripts[0]!, nodeTitle: "Old candidate" },
        ],
      });
    });
    expect(screen.queryByText("Old candidate")).toBeNull();
    await user.click(
      screen.getByRole("button", { name: "Confirm & Continue" }),
    );
    await waitFor(() => expect(confirm).toHaveBeenCalledTimes(1));
    view.rerender(dialog("third"));
    await screen.findByText("Current candidate");
    await act(async () => {
      resolveOldConfirmation({ confirmedCount: 2 });
    });
    expect(onConfirmed).not.toHaveBeenCalled();
    expect(onOpenChange).not.toHaveBeenCalled();
    await user.click(
      screen.getByRole("button", { name: "Confirm & Continue" }),
    );
    await waitFor(() => expect(onConfirmed).toHaveBeenCalledTimes(1));
    expect(confirm.mock.calls[1]?.[0]).toEqual({
      runId: "run-1",
      ...(selection === "preview"
        ? { previewId: "third" }
        : { intent: "resume", rollback: "checkpoint" }),
      confirmations: [{ nodeId: "s1", fingerprint: "current-fp" }],
    });
    runtime.dispose();
  });

  it("refreshes stale reviewed bytes and presents each distinct fingerprint of the same node", async () => {
    const user = userEvent.setup();
    const first = {
      ...PREVIEW_WITH_SCRIPTS.scripts[0]!,
      applicableScope: "item 1",
    };
    const second = {
      ...first,
      inlineCode: "different revision",
      fingerprint: "second-fp",
      applicableScope: "item 2+",
    };
    const preview = vi
      .fn<NonNullable<TestHandlers["previewWorkflowRunScriptConfirmation"]>>()
      .mockResolvedValueOnce({
        ...PREVIEW_WITH_SCRIPTS,
        scripts: [first, second],
      })
      .mockResolvedValueOnce({
        ...PREVIEW_WITH_SCRIPTS,
        scripts: [
          { ...first, inlineCode: "updated bytes", fingerprint: "updated-fp" },
          second,
        ],
      });
    const confirm = vi
      .fn<NonNullable<TestHandlers["confirmWorkflowRunScripts"]>>()
      .mockRejectedValueOnce(scriptConfirmationRequired())
      .mockResolvedValueOnce({ confirmedCount: 2 });
    const client = createTestClient({
      previewWorkflowRunScriptConfirmation: preview,
      confirmWorkflowRunScripts: confirm,
    });
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );
    const onConfirmed = vi.fn();
    render(
      <Wrapper>
        <ScriptConfirmationDialog
          open
          runId="run-1"
          previewId="candidate"
          onOpenChange={vi.fn()}
          onConfirmed={onConfirmed}
        />
      </Wrapper>,
    );
    await screen.findByText("different revision");
    await user.click(
      screen.getByRole("button", { name: "Confirm & Continue" }),
    );
    await screen.findByText("updated bytes");
    expect(onConfirmed).not.toHaveBeenCalled();
    await user.click(
      screen.getByRole("button", { name: "Confirm & Continue" }),
    );
    await waitFor(() => expect(onConfirmed).toHaveBeenCalledTimes(1));
    expect(confirm.mock.calls[1]?.[0]).toEqual({
      runId: "run-1",
      previewId: "candidate",
      confirmations: [
        { nodeId: "s1", fingerprint: "updated-fp" },
        { nodeId: "s1", fingerprint: "second-fp" },
      ],
    });
    runtime.dispose();
  });
  it("opens from ResumeRunDialog on workflow_script_origin_blocked and retries resume after confirming", async () => {
    const user = userEvent.setup();
    const resumePreview: PreviewWorkflowRunResumeResponse = {
      resumable: true,
      failedNodes: [],
      nodeFilesAvailable: false,
      nodeFilesUnavailableReason: "no_file_changes",
      checkpointAvailable: false,
      checkpointUnavailableReason: "no_checkpoint",
      currentSnapshotId: "snap-1",
      currentSnapshotVersion: "v1",
      publishedSnapshotId: null,
      publishedSnapshotVersion: null,
      publishedSnapshotSwitchable: false,
      publishedSnapshotIncompatibleReason: null,
    };
    let attempts = 0;
    const resumeFromFailure = vi.fn(async (request: { runId: string }) => {
      attempts += 1;
      if (attempts === 1) {
        throw scriptConfirmationRequired();
      }
      return {
        run: {
          id: request.runId,
          workspaceId: "ws-1",
          workflowId: "wf-1",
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
      };
    });
    const confirmScripts = vi.fn<
      (
        request: ConfirmWorkflowRunScriptsRequest,
      ) => Promise<{ confirmedCount: number }>
    >(async () => ({
      confirmedCount: 2,
    }));
    const onResumed = vi.fn();
    const handlers: TestHandlers = {
      previewWorkflowRunResume: vi.fn(async () => resumePreview),
      resumeWorkflowRunFromFailure: resumeFromFailure,
      previewWorkflowRunScriptConfirmation: vi.fn(
        async () => PREVIEW_WITH_SCRIPTS,
      ),
      confirmWorkflowRunScripts: confirmScripts,
    };
    const client = createTestClient(handlers);
    const runtime = createMemoryWorkflowRuntime();
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      runtime,
    );

    render(
      <Wrapper>
        <ResumeRunDialog
          open
          runId="run-1"
          workflowId="workflow-1"
          onOpenChange={vi.fn()}
          onResumed={onResumed}
        />
      </Wrapper>,
    );

    const resumeButton = await screen.findByRole("button", {
      name: /resume/i,
    });
    await waitFor(() => expect(resumeButton).toBeEnabled());
    await user.click(resumeButton);

    const confirmScriptsButton = await screen.findByRole("button", {
      name: "Confirm & Continue",
    });
    await user.click(confirmScriptsButton);

    await waitFor(() => {
      expect(confirmScripts).toHaveBeenCalledTimes(1);
      expect(resumeFromFailure).toHaveBeenCalledTimes(2);
      expect(onResumed).toHaveBeenCalledTimes(1);
    });
    runtime.dispose();
  });
});

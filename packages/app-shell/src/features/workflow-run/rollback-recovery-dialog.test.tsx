import { RemoteContractError } from "@ora/contracts";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createChatStore } from "@ora/chat";
import { createMemoryWorkflowRuntime } from "@ora/workflow-runtime/memory";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { appI18n } from "../../i18n/i18n-instance";
import { createTestClient } from "../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { RollbackRecoveryDialog } from "./rollback-recovery-dialog";
import * as attentionReminders from "../../state/notifications/attention-reminders";

describe("RollbackRecoveryDialog", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("en-US");
  });

  it("shows the original refusal and requires a fresh explicit confirmation", async () => {
    const previewRollbackRecovery = vi.fn(async () => ({
      confirmation: "confirmed-state",
      changes: [
        { path: "file.txt", operation: "restore" as const },
        {
          path: "new.txt",
          operation: "delete" as const,
        },
      ],
    }));
    const restoreRollbackRecovery = vi.fn(async () => ({
      preRestoreCheckpoint: "saved-before-restore",
    }));
    const client = createTestClient({
      previewRollbackRecovery,
      restoreRollbackRecovery,
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      createMemoryWorkflowRuntime(),
    );
    render(
      <Wrapper>
        <RollbackRecoveryDialog
          runId="run-1"
          checkpoint="saved-before-rollback"
          resumeError="Resume changed"
          onClose={vi.fn()}
        />
      </Wrapper>,
    );
    expect(screen.getByText("Resume changed")).toBeVisible();
    expect(restoreRollbackRecovery).not.toHaveBeenCalled();
    await userEvent.click(
      screen.getByRole("button", { name: "Preview file changes" }),
    );
    expect(await screen.findByText("Restore file.txt")).toBeVisible();
    expect(screen.getByText("Delete new.txt")).toBeVisible();
    expect(restoreRollbackRecovery).not.toHaveBeenCalled();
    await userEvent.click(
      screen.getByRole("button", { name: "Restore confirmed files" }),
    );
    expect(await screen.findByText(/saved-before-restore/)).toBeVisible();
    expect(previewRollbackRecovery).toHaveBeenCalledWith(
      {
        runId: "run-1",
        checkpoint: "saved-before-rollback",
      },
      undefined,
    );
    expect(restoreRollbackRecovery).toHaveBeenCalledWith(
      {
        runId: "run-1",
        checkpoint: "saved-before-rollback",
        confirmation: "confirmed-state",
      },
      undefined,
    );
  });
  it("explains the path that could not be backed up and allows another preview", async () => {
    const previewRollbackRecovery = vi.fn(async () => ({
      confirmation: "confirmation",
      changes: [{ path: "ignored.txt", operation: "restore" as const }],
    }));
    const restoreRollbackRecovery = vi.fn(async () => {
      throw new RemoteContractError(
        {
          code: "internal_error",
          params: { unbackedPath: "ignored.txt" },
          requestId: "550e8400-e29b-41d4-a716-446655440001",
        },
        null,
      );
    });
    const client = createTestClient({
      previewRollbackRecovery,
      restoreRollbackRecovery,
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      createMemoryWorkflowRuntime(),
    );
    render(
      <Wrapper>
        <RollbackRecoveryDialog
          runId="run-1"
          checkpoint="checkpoint"
          resumeError="Resume changed"
          onClose={vi.fn()}
        />
      </Wrapper>,
    );
    await userEvent.click(
      screen.getByRole("button", { name: "Preview file changes" }),
    );
    await userEvent.click(
      await screen.findByRole("button", { name: "Restore confirmed files" }),
    );
    expect(
      await screen.findByText(/could not back up ignored.txt/),
    ).toBeVisible();
    expect(
      screen.getByRole("button", { name: "Preview file changes" }),
    ).toBeEnabled();
    expect(screen.getByText("Resume changed")).toBeVisible();
  });
  it("shows the backup from a partial restore failure and requires a new confirmation", async () => {
    const previewRollbackRecovery = vi
      .fn()
      .mockResolvedValueOnce({
        confirmation: "before-partial-write",
        changes: [
          { path: "first.txt", operation: "restore" as const },
          { path: "second.txt", operation: "restore" as const },
        ],
      })
      .mockResolvedValueOnce({
        confirmation: "after-partial-write",
        changes: [{ path: "second.txt", operation: "restore" as const }],
      });
    const restoreRollbackRecovery = vi
      .fn()
      .mockRejectedValueOnce(
        new RemoteContractError(
          {
            code: "internal_error",
            params: { preRestoreCheckpoint: "partial-restore-backup" },
            requestId: "550e8400-e29b-41d4-a716-446655440001",
          },
          null,
        ),
      )
      .mockResolvedValueOnce({ preRestoreCheckpoint: "retry-backup" });
    const client = createTestClient({
      previewRollbackRecovery,
      restoreRollbackRecovery,
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
      createMemoryWorkflowRuntime(),
    );
    render(
      <Wrapper>
        <RollbackRecoveryDialog
          runId="run-1"
          checkpoint="source-checkpoint"
          resumeError="Resume changed"
          onClose={vi.fn()}
        />
      </Wrapper>,
    );
    await userEvent.click(
      screen.getByRole("button", { name: "Preview file changes" }),
    );
    expect(await screen.findByText("Restore first.txt")).toBeVisible();
    await userEvent.click(
      screen.getByRole("button", { name: "Restore confirmed files" }),
    );
    expect(await screen.findByRole("status")).toHaveTextContent(
      "partial-restore-backup",
    );
    expect(screen.getByText("Resume changed")).toBeVisible();
    expect(
      screen.queryByRole("button", { name: "Restore confirmed files" }),
    ).not.toBeInTheDocument();
    expect(previewRollbackRecovery).toHaveBeenCalledTimes(1);
    expect(restoreRollbackRecovery).toHaveBeenCalledTimes(1);
    await userEvent.click(
      screen.getByRole("button", { name: "Preview file changes" }),
    );
    expect(await screen.findByText("Restore second.txt")).toBeVisible();
    expect(screen.queryByText("Restore first.txt")).not.toBeInTheDocument();
    expect(restoreRollbackRecovery).toHaveBeenCalledTimes(1);
    await userEvent.click(
      screen.getByRole("button", { name: "Restore confirmed files" }),
    );
    expect(await screen.findByText(/retry-backup/)).toBeVisible();
    expect(restoreRollbackRecovery).toHaveBeenNthCalledWith(
      1,
      {
        runId: "run-1",
        checkpoint: "source-checkpoint",
        confirmation: "before-partial-write",
      },
      undefined,
    );
    expect(restoreRollbackRecovery).toHaveBeenNthCalledWith(
      2,
      {
        runId: "run-1",
        checkpoint: "source-checkpoint",
        confirmation: "after-partial-write",
      },
      undefined,
    );
  });

  it("shows busy holder details, requires a fresh preview, and opens the conflicting run", async () => {
    const navigate = vi.spyOn(attentionReminders, "openWorktreeHolder")
      .mockResolvedValue(true);
    try {
      const client = createTestClient({
        previewRollbackRecovery: async () => ({
          confirmation: "confirmation",
          changes: [{ path: "file.txt", operation: "restore" }],
        }),
        restoreRollbackRecovery: async () => {
          throw new RemoteContractError({
            code: "workspace_busy",
            params: {
              holders: [{
                kind: "run",
                id: "other-run",
                name: "Other run",
                status: "waiting_input",
              }],
            },
            requestId: "550e8400-e29b-41d4-a716-446655440001",
          }, null);
        },
      });
      const onClose = vi.fn();
      const Wrapper = createHookWrapper(
        client,
        createTestQueryClient(),
        createChatStore(client.session),
        createMemoryWorkflowRuntime(),
      );
      render(
        <Wrapper>
          <RollbackRecoveryDialog
            runId="run-1"
            checkpoint="checkpoint"
            resumeError="Resume changed"
            onClose={onClose}
          />
        </Wrapper>,
      );
      await userEvent.click(
        screen.getByRole("button", { name: "Preview file changes" }),
      );
      await userEvent.click(
        await screen.findByRole("button", { name: "Restore confirmed files" }),
      );
      expect(await screen.findByText(/Other run.*other-run.*Waiting for input/))
        .toBeVisible();
      expect(screen.getByRole("button", { name: "Preview file changes" }))
        .toBeEnabled();
      await userEvent.click(
        screen.getByRole("button", { name: "Open Other run" }),
      );
      expect(navigate).toHaveBeenCalledWith(
        expect.anything(),
        "run",
        "other-run",
        expect.any(Function),
      );
      expect(onClose).toHaveBeenCalledWith(false);
    } finally {
      navigate.mockRestore();
    }
  });
});

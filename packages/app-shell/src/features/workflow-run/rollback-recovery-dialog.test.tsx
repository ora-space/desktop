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
});

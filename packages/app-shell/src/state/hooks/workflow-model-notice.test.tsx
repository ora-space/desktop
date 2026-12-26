import { Toaster } from "@ora/ui";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it } from "vitest";
import type { AppEvent } from "@ora/contracts";
import "../../i18n/i18n-instance";
import { createTestClient } from "../../test/contracts-transport";
import {
  createTestQueryClient,
  renderHookWithClient,
} from "../../test/hook-harness";
import { useAppEvents } from "./use-app-events";

it("keeps keyboard focus and the draft while duplicate model notices appear and expire", async () => {
  const user = userEvent.setup();
  render(
    <>
      <textarea aria-label="Prompt" />
      <Toaster />
    </>,
  );
  const input = screen.getByRole("textbox");
  await user.type(input, "before");
  const client = createTestClient({
    watchAppEvents: async function* (
      _request,
      options,
    ): AsyncGenerator<AppEvent> {
      const event = {
        type: "workflow_model_switched",
        run_id: "keyboard",
        agent_ref: "official/example",
        model_id: "available-model",
      } as const;
      yield event;
      yield event;
      const signal = options?.signal;
      if (signal && !signal.aborted)
        await new Promise<void>((resolve) =>
          signal.addEventListener("abort", () => resolve(), { once: true }),
        );
    },
  });
  const { unmount } = renderHookWithClient(
    () => useAppEvents(client),
    client,
    createTestQueryClient(),
  );
  try {
    expect(await screen.findAllByText(/available-model/)).toHaveLength(1);
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(input).toHaveFocus();
    await user.keyboard(" during");
    await waitFor(
      () => expect(screen.queryByText(/available-model/)).toBeNull(),
      { timeout: 6500 },
    );
    expect(input).toHaveFocus();
    await user.keyboard(" after");
    expect(input).toHaveValue("before during after");
  } finally {
    unmount();
  }
}, 10000);

import { Toaster } from "@ora/ui";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { appI18n } from "../../i18n/i18n-instance";
import { createAppReminderPresenter } from "./app-reminders";
import type { FocusSource, Reminder } from "./reminder-presenter";

/** A host whose window is in the foreground, so every reminder becomes an in-app toast. */
const foreground: FocusSource = {
  isFocused: async () => true,
  onFocusChanged: () => () => undefined,
};

/** Builds a chat reminder whose navigation answers with the given outcomes in order. */
function reminder(
  outcomes: boolean[],
  session = "session-1",
  title = "Payments",
): Reminder {
  return {
    key: `session:${session}:7`,
    target: `session:${session}`,
    group: "chat",
    title,
    body: "The agent finished and is waiting for you.",
    tone: "success",
    viewing: "silence_while_viewing",
    isViewing: () => false,
    open: async () => outcomes.shift() ?? false,
  };
}

/** Lets Sonner's exit animation (200 ms before it deletes a toast) run its course. */
async function pastToastExit(): Promise<void> {
  await act(() => new Promise((resolve) => setTimeout(resolve, 400)));
}

let presenter: ReturnType<typeof createAppReminderPresenter> | undefined;

beforeEach(async () => {
  await act(() => appI18n.changeLanguage("en-US"));
  // Sonner captures the pointer for swipe-to-dismiss; jsdom implements no pointer capture.
  for (const method of [
    "setPointerCapture",
    "releasePointerCapture",
  ] as const) {
    if (!(method in HTMLElement.prototype)) {
      Object.defineProperty(HTMLElement.prototype, method, {
        configurable: true,
        value: () => undefined,
      });
    }
  }
  if (!("hasPointerCapture" in HTMLElement.prototype)) {
    Object.defineProperty(HTMLElement.prototype, "hasPointerCapture", {
      configurable: true,
      value: () => false,
    });
  }
});

afterEach(() => {
  presenter?.dispose();
  presenter = undefined;
});

describe("app reminders on the shell's toaster", () => {
  // Sonner deletes a toast after its action unless the click is prevented, and a toast shown again
  // under the same id while it exits goes with it, so a failed "View" lost its retry entry
  // (review of #935, P2-3).
  it("keeps the toast after a failed View and closes it after a successful one", async () => {
    const user = userEvent.setup();
    render(<Toaster />);
    presenter = createAppReminderPresenter(null, foreground);

    act(() => presenter?.present(reminder([false, true])));
    await user.click(await screen.findByRole("button", { name: "View" }));
    await pastToastExit();
    const afterFailure = screen.queryByText("Payments") !== null;
    await user.click(screen.getByRole("button", { name: "View" }));
    await waitFor(() => expect(screen.queryByText("Payments")).toBeNull());

    expect(afterFailure).toBe(true);
  });

  // A flushed entry stands in for a system notification the user may never have seen; Sonner's
  // 4 s default would let it expire unseen (review of #935, item 2).
  it("keeps a flushed entry past Sonner's timeout while a toast raised in the app expires", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    try {
      render(<Toaster />);
      let changeFocus: (focused: boolean) => void = () => undefined;
      presenter = createAppReminderPresenter(null, {
        isFocused: async () => false,
        onFocusChanged: (listener) => {
          changeFocus = listener;
          return () => undefined;
        },
      });
      await act(() => vi.advanceTimersByTimeAsync(0));

      act(() => presenter?.present(reminder([], "away", "While away")));
      act(() => changeFocus(true));
      act(() => presenter?.present(reminder([], "here", "While here")));
      await act(() => vi.advanceTimersByTimeAsync(0));
      const shown = [
        screen.queryByText("While away") !== null,
        screen.queryByText("While here") !== null,
      ];
      await act(() => vi.advanceTimersByTimeAsync(10_000));

      expect([
        shown,
        [
          screen.queryByText("While away") !== null,
          screen.queryByText("While here") !== null,
        ],
        screen.getAllByRole("button", { name: "Close toast" }).length,
      ]).toEqual([[true, true], [true, false], 1]);
    } finally {
      vi.useRealTimers();
    }
  });
});

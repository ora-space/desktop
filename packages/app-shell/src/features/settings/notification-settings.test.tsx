import { createChatStore } from "@ora/chat";
import type {
  ContractsClient,
  NotificationPreferencesResponse,
} from "@ora/contracts";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { appI18n } from "../../i18n/i18n-instance";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import {
  createSettingsMemory,
  settingsHandlers,
} from "../../test/memory/settings";
import { NotificationSettings } from "./notification-settings";

/** Renders the section from the real hook so query and mutation behavior stay covered together. */
function renderSettings(
  client: ContractsClient,
  queryClient = createTestQueryClient(),
) {
  const Wrapper = createHookWrapper(
    client,
    queryClient,
    createChatStore(client.session),
  );
  return render(<NotificationSettings />, { wrapper: Wrapper });
}

/** Reads each switch as `[name, checked, enabled]`, in page order. */
function switches(): Array<[string, boolean, boolean]> {
  return screen
    .getAllByRole("switch")
    .map((element) => [
      element.getAttribute("aria-label") ?? "",
      element.getAttribute("aria-checked") === "true",
      element.getAttribute("aria-disabled") !== "true" &&
        !element.hasAttribute("disabled"),
    ]);
}

describe("NotificationSettings", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("en-US");
  });

  it("starts all on and states that scheduled task notifications are not affected", async () => {
    const client = createTestClient(settingsHandlers(createSettingsMemory()));
    renderSettings(client);

    await waitFor(() =>
      expect(switches()).toEqual([
        ["Chat and workflow reminders", true, true],
        ["Chat turn ended", true, true],
        ["Workflow waiting for you", true, true],
        ["Workflow run ended", true, true],
      ]),
    );
    expect(
      screen.getByText(
        "Scheduled task start, failure, timeout and missed-run notifications are not affected by these switches.",
      ),
    ).toBeInTheDocument();
  });

  it("turning the master switch off locks the categories but keeps their values", async () => {
    const user = userEvent.setup();
    const state = createSettingsMemory();
    const client = createTestClient(settingsHandlers(state));
    renderSettings(client);

    const category = await screen.findByRole("switch", {
      name: "Chat turn ended",
    });
    await waitFor(() => expect(category).toBeEnabled());
    await user.click(category);
    await waitFor(() =>
      expect(state.notificationPreferences.chatTurns).toBe(false),
    );
    await user.click(
      screen.getByRole("switch", { name: "Chat and workflow reminders" }),
    );

    await waitFor(() =>
      expect(switches()).toEqual([
        ["Chat and workflow reminders", false, true],
        ["Chat turn ended", false, false],
        ["Workflow waiting for you", true, false],
        ["Workflow run ended", true, false],
      ]),
    );
    expect(state.notificationPreferences).toEqual({
      chatAndWorkflow: false,
      chatTurns: false,
      workflowAwaiting: true,
      workflowRunEnded: true,
    });
  });

  it("saves the run-end category on its own", async () => {
    const user = userEvent.setup();
    const state = createSettingsMemory();
    renderSettings(createTestClient(settingsHandlers(state)));

    const category = await screen.findByRole("switch", {
      name: "Workflow run ended",
    });
    await waitFor(() => expect(category).toBeEnabled());
    await user.click(category);

    await waitFor(() => expect(category).not.toBeChecked());
    expect(state.notificationPreferences).toEqual({
      chatAndWorkflow: true,
      chatTurns: true,
      workflowAwaiting: true,
      workflowRunEnded: false,
    });
  });

  // Leaving the settings category unmounts the page; coming back must not start a second
  // whole-value save on the cached base while the first is still in flight (review of #935, P2-1).
  it("keeps a remounted page locked while an earlier save is still in flight", async () => {
    const user = userEvent.setup();
    const handlers: TestHandlers = settingsHandlers(createSettingsMemory());
    let resolveUpdate:
      ((response: NotificationPreferencesResponse) => void) | undefined;
    handlers.setNotificationPreferences = vi.fn(
      ({ preferences }) =>
        new Promise<NotificationPreferencesResponse>((resolve) => {
          resolveUpdate = () => resolve({ preferences });
        }),
    );
    const client = createTestClient(handlers);
    const queryClient = createTestQueryClient();
    const first = renderSettings(client, queryClient);
    const master = await screen.findByRole("switch", {
      name: "Chat and workflow reminders",
    });
    await waitFor(() => expect(master).toBeEnabled());
    await user.click(master);
    await waitFor(() =>
      expect(master).toHaveAttribute("aria-disabled", "true"),
    );
    first.unmount();

    renderSettings(client, queryClient);
    const remounted = await screen.findByRole("switch", {
      name: "Chat turn ended",
    });
    const whileSaving = switches();
    await user.click(remounted);
    const callsWhileSaving = vi.mocked(handlers.setNotificationPreferences).mock
      .calls.length;
    await act(async () =>
      resolveUpdate?.({} as NotificationPreferencesResponse),
    );
    await waitFor(() =>
      expect(switches()).toEqual([
        ["Chat and workflow reminders", false, true],
        ["Chat turn ended", true, false],
        ["Workflow waiting for you", true, false],
        ["Workflow run ended", true, false],
      ]),
    );

    expect([
      whileSaving.map(([, , enabled]) => enabled),
      callsWhileSaving,
    ]).toEqual([[false, false, false, false], 1]);
  });

  it("keeps the stored value after a failed save and allows one save at a time", async () => {
    const user = userEvent.setup();
    const handlers: TestHandlers = settingsHandlers(createSettingsMemory());
    let rejectUpdate: ((reason: Error) => void) | undefined;
    handlers.setNotificationPreferences = vi.fn(
      () =>
        new Promise<NotificationPreferencesResponse>((_resolve, reject) => {
          rejectUpdate = reject;
        }),
    );
    renderSettings(createTestClient(handlers));

    const master = await screen.findByRole("switch", {
      name: "Chat and workflow reminders",
    });
    await waitFor(() => expect(master).toBeEnabled());
    await user.click(master);
    await waitFor(() =>
      expect(master).toHaveAttribute("aria-disabled", "true"),
    );
    await user.click(master);
    expect(handlers.setNotificationPreferences).toHaveBeenCalledTimes(1);

    rejectUpdate?.(new Error("persistence failed"));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "last effective settings",
    );
    expect(master).toBeChecked();
  });
});

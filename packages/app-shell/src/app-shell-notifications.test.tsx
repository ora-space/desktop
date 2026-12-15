import { act, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import type { AppEvent } from "@ora/contracts";
import { AppShell } from "./app-shell";
import { appI18n } from "./i18n/i18n-instance";
import {
  createTestClient,
  type TestHandlers,
} from "./test/contracts-transport";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "./test/memory/workspaces";
import { createSessionMemory, sessionHandlers } from "./test/memory/sessions";
import {
  agentRuntimeHandlers,
  createAgentRuntimeMemory,
} from "./test/memory/agent-runtime";
import { createPluginMemory, pluginHandlers } from "./test/memory/plugins";
import { agentHandlers, createAgentMemory } from "./test/memory/agents";
import { createSkillMemory, skillHandlers } from "./test/memory/skills";
import { createSettingsMemory, settingsHandlers } from "./test/memory/settings";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "./test/memory/workflows";
import { createStubPlatform } from "./test/stub-platform";
import type { DesktopNotificationOptions } from "./platform";

/** State for the shell surfaces this test mounts; no unrelated fixtures are initialized. */
function createFixtureState() {
  return {
    ...createWorkspaceMemory(),
    ...createSessionMemory(),
    ...createAgentRuntimeMemory(),
    ...createPluginMemory(),
    ...createAgentMemory(),
    ...createSkillMemory(),
    ...createSettingsMemory(),
    ...createWorkflowMemory(),
  };
}

/**
 * Streams `ready`, then one chat attention fact, then stays open until the shell unmounts, the way
 * the host's application event stream does.
 */
async function* streamWithOneFact(
  _request: unknown,
  options?: { signal?: AbortSignal },
): AsyncGenerator<AppEvent> {
  yield { type: "ready" };
  yield {
    type: "attention_required",
    key: "session:session-1:7",
    target: { kind: "session", sessionId: "session-1" },
    kind: "turn_completed",
  };
  await new Promise<void>((resolve) => {
    const signal = options?.signal;
    if (signal === undefined || signal.aborted) {
      resolve();
      return;
    }
    signal.addEventListener("abort", () => resolve(), { once: true });
  });
}

beforeEach(async () => {
  window.localStorage.clear();
  await act(() => appI18n.changeLanguage("en"));
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("AppShell reminders", () => {
  // The event subscription lives above the shell content; it must still reach the host the shell
  // was given, or an unfocused window never shows the system notification (review of #935, P1-1).
  it("hands a fact that arrives while the window is unfocused to the host's notifications", async () => {
    const state = createFixtureState();
    const handlers: TestHandlers = {
      ...workspaceHandlers(state),
      ...sessionHandlers(state),
      ...agentRuntimeHandlers(state),
      ...pluginHandlers(state),
      ...agentHandlers(state),
      ...skillHandlers(state),
      ...settingsHandlers(state),
      ...workflowHandlers(state),
      watchAppEvents: streamWithOneFact,
    };
    const client = createTestClient(handlers);
    const show = vi.fn<
      (options: DesktopNotificationOptions) => Promise<boolean>
    >(async () => true);
    const focusListeners: Array<(focused: boolean) => void> = [];
    const platform = {
      ...createStubPlatform(),
      desktopNotifications: { show },
      windowFocus: {
        isFocused: async () => false,
        onFocusChanged: (listener: (focused: boolean) => void) => {
          focusListeners.push(listener);
          return () => undefined;
        },
      },
    };
    // The page itself claims focus: only the host's answer may decide the channel.
    vi.spyOn(document, "hasFocus").mockReturnValue(true);

    const { unmount } = render(
      <AppShell
        client={client}
        chatStore={createChatStore(client.session)}
        platform={platform}
        user={{ name: "Eric", email: "eric@example.com" }}
      />,
    );

    await waitFor(() => expect(show).toHaveBeenCalledTimes(1));
    expect(focusListeners.length).toBeGreaterThan(0);
    unmount();
  });
});

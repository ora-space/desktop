import * as picker from "./model-selector";
import { PlatformProvider, type PlatformAdapter } from "../../platform";
import { createStubPlatform } from "../../test/stub-platform";
import { testedProvider, visionTarget } from "./pdf-vision";
import { useLayoutEffect } from "react";
import { DocumentList } from "./document-attachments";
import { preparePdf, unknownTarget } from "./pdf-vision";
import { selectPages } from "./pdf-pages";
import { conversationKeyFor } from "../../state/stores/conversation-key";
import { RemoteContractError } from "@ora/contracts";
import { createElement, StrictMode, type ReactNode } from "react";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  ChatContent,
  ChatMessage,
  ChatThought,
  ChatToolCall,
  ChatTurn,
  ChatTurnItem,
} from "@ora/chat";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@ora/ui";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { ContractsClientContext } from "../../contracts-client-context";
import { ChatStoreContext } from "../../chat-store-context";
import { createChatStore } from "@ora/chat";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "../../test/memory/workspaces";
import {
  createSessionMemory,
  sessionHandlers,
} from "../../test/memory/sessions";
import {
  createAgentRuntimeMemory,
  agentRuntimeHandlers,
} from "../../test/memory/agent-runtime";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import { formatClock } from "../../lib/format";
import { ChatView } from "./chat-view";
import { Composer } from "./composer";
import { WorkspaceFilesView } from "../files/workspace-files-view";
import { TaskChangesNavigationProvider } from "../diff/task-changes-navigation";
import { ConversationNavigator } from "./conversation-navigator";
import { MessageList } from "./message-list";
import { ToolCallBlock } from "./tool-call-block";
import { useComposerInputStore } from "../../state/stores/composer-input-store";
import {
  resetComposerFileDeliveriesForTests,
  useComposerFileContextStore,
} from "../../state/stores/composer-file-context-store";
import { useDraftSessionsStore } from "../../state/stores/draft-sessions-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import {
  DraftSendAbandonedError,
  noteFailedSendSession,
  reparkDraftComposerContent,
} from "../../state/session-drafts";
import { FILE_MENTION_DEBOUNCE_MS } from "./use-composer-file-mentions";

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return {
    ...createWorkspaceMemory(),
    ...createSessionMemory(),
    ...createAgentRuntimeMemory(),
    ...createPluginMemory(),
  };
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    ...workspaceHandlers(state),
    ...sessionHandlers(state),
    ...agentRuntimeHandlers(state),
    ...pluginHandlers(state),
  };
}

void appI18n;

function composerText(element: HTMLElement): string {
  return element.dataset.composerText ?? "";
}

/**
 * A quote that fails to insert is reported as an alert banner, never thrown, so
 * "the chip is in the document" is not proof the insert succeeded — a partially
 * applied insert produces both. Every quote test asserts the banner is absent.
 */
function expectNoComposerInjectError(): void {
  expect(screen.queryByRole("alert")).toBeNull();
}

/** Flushes conversation hydrate / chip-inject microtasks scheduled from effects. */
async function flushComposerEffects(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

afterEach(() => {
  // Unsubscribe mounted composers before resetting the document store.
  cleanup();
  vi.unstubAllGlobals();
  // A test that set fake timers and was aborted by its own timeout would
  // otherwise strand every later userEvent await on a clock nobody advances.
  vi.useRealTimers();
  useDraftSessionsStore.getState().clear();
  useComposerInputStore.getState().reset();
  resetComposerFileDeliveriesForTests();
  useComposerFileContextStore.setState({ pendingByConversation: {} });
});

/** Stale-time-zero QueryClient so tests don't need to wait for refetch intervals. */
function createTestQueryClient() {
  return new QueryClient({
    defaultOptions: {
      queries: { retry: false, staleTime: 0 },
      mutations: { retry: false },
    },
  });
}

/** Renders chat components wrapped in all providers required by the app shell. */
function renderWithI18n(element: ReactNode, overrides?: Partial<TestHandlers>) {
  const clientHandlers: TestHandlers =
    createFixtureHandlers(createFixtureState());
  Object.assign(clientHandlers, overrides);
  const client = createTestClient(clientHandlers);
  const queryClient = createTestQueryClient();
  const chatStore = createChatStore(client.session);
  // A wrapper (rather than a one-off wrapped element) so `rerender` re-applies
  // every provider — the model selector reads the contracts client and the
  // conversation's configuration options on each pass.
  const wrapper = ({ children }: { children: ReactNode }) =>
    createElement(
      QueryClientProvider,
      { client: queryClient },
      createElement(
        ContractsClientContext.Provider,
        { value: client },
        createElement(
          ChatStoreContext.Provider,
          { value: chatStore },
          createElement(AppI18nProvider, null, children),
        ),
      ),
    );
  return {
    ...render(element, { wrapper }),
    client,
    queryClient,
  };
}

/** Builds one response turn so tests can describe threads without protocol plumbing. */
function turn(
  id: string,
  content: string,
  createdAt: number,
  items: ChatTurnItem[] = [],
  status: ChatTurn["status"] = "completed",
): ChatTurn {
  return {
    id,
    userMessage: {
      kind: "message",
      id: `${id}-user`,
      role: "user",
      content,
      createdAt,
    },
    items,
    status,
    stopReason: null,
    error: null,
    createdAt,
  };
}

/** Builds one assistant text item that lives inside a response turn. */
function assistantItem(
  id: string,
  content: string,
  createdAt: number,
): ChatMessage {
  return { kind: "message", id, role: "assistant", content, createdAt };
}

/** Builds one in-progress tool call so tests can stand in for non-text agent work. */
function toolCallItem(id: string, createdAt: number): ChatToolCall {
  return {
    kind: "toolCall",
    id,
    title: "Read file",
    status: "in_progress",
    content: [],
    locations: [],
    createdAt,
    updatedAt: createdAt,
  };
}

/** Builds one completed file read with a structured path for activity summaries. */
function completedReadItem(
  id: string,
  path: string,
  createdAt: number,
): ChatToolCall {
  return {
    kind: "toolCall",
    id,
    title: `Read ${path}`,
    toolKind: "read",
    status: "completed",
    content: [],
    locations: [{ path }],
    createdAt,
    updatedAt: createdAt,
  };
}

/** Builds one live file read so the header can expose its current structured target. */
function activeReadItem(
  id: string,
  path: string,
  createdAt: number,
): ChatToolCall {
  return {
    ...completedReadItem(id, path, createdAt),
    status: "in_progress",
  };
}

/** Builds one completed edit with a path for change-group coverage. */
function completedEditItem(
  id: string,
  path: string,
  createdAt: number,
): ChatToolCall {
  return {
    kind: "toolCall",
    id,
    title: path,
    toolKind: "edit",
    status: "completed",
    content: [],
    locations: [{ path }],
    createdAt,
    updatedAt: createdAt,
  };
}

/** Builds one completed command for command-group coverage. */
function completedCommandItem(
  id: string,
  title: string,
  createdAt: number,
): ChatToolCall {
  return {
    kind: "toolCall",
    id,
    title,
    toolKind: "execute",
    status: "completed",
    content: [],
    locations: [],
    createdAt,
    updatedAt: createdAt,
  };
}

/** Builds one reasoning update for activity timeline coverage. */
function thoughtItem(
  id: string,
  content: string,
  createdAt: number,
): ChatThought {
  return { kind: "thought", id, content, createdAt };
}

describe("Tool calls", () => {
  it("renders a cancelled tool as settled instead of running", () => {
    renderWithI18n(
      <ToolCallBlock
        tool={{
          ...toolCallItem("tool-1", 100),
          status: "cancelled",
        }}
      />,
    );

    expect(screen.getByText(/已取消|Cancelled/)).toBeVisible();
    expect(screen.queryByText(/执行中|Running/)).toBeNull();
  });
});

describe("Composer", () => {
  it("does not offer the retired Spec mode toggle in the footer", () => {
    renderWithI18n(<Composer onSend={vi.fn()} isResponding={false} />);

    expect(
      screen.queryByRole("button", { name: /Spec 模式|Spec mode/ }),
    ).toBeNull();
    expect(screen.queryByText("Spec 模式")).toBeNull();
    expect(screen.queryByText("Spec mode")).toBeNull();
  });

  it("sends trimmed text with Enter and clears the textarea", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "  hello{Enter}");

    expect(onSend).toHaveBeenCalledWith("hello");
    expect(composerText(textarea)).toBe("");
  });

  it("uses Shift+Enter for a newline without sending", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "first{Shift>}{Enter}{/Shift}second");

    expect(onSend).not.toHaveBeenCalled();
    expect(composerText(textarea)).toBe("first\nsecond");
  });

  it("filters available commands and inserts the keyboard selection without executing it", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    renderWithI18n(
      <Composer
        onSend={onSend}
        isResponding={false}
        availableCommands={[
          { name: "review", description: "Review current changes" },
          {
            name: "test",
            description: "Run the test suite",
            input: { hint: "package" },
          },
        ]}
      />,
    );

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "/");
    expect(
      await screen.findByRole("listbox", { name: "快捷操作" }),
    ).toBeVisible();
    expect(screen.getAllByRole("option")).toHaveLength(3);

    await user.keyboard("{ArrowDown}{Enter}");

    expect(composerText(textarea)).toBe("/test ");
    await waitFor(() => expect(textarea).toHaveFocus());
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
    expect(onSend).not.toHaveBeenCalled();
  });

  it("marks but still sends an unavailable leading slash command", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    renderWithI18n(
      <Composer
        onSend={onSend}
        isResponding={false}
        availableCommands={[{ name: "test", description: "Run tests" }]}
      />,
    );

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "/mcp");

    const marker = textarea.querySelector(".composer-unsupported-command");
    expect(marker).toHaveAttribute("data-unsupported-command", "mcp");
    expect(marker?.getAttribute("title")).toMatch(
      /Agent 插件不支持命令 \/mcp|Agent plugin does not support the command \/mcp/,
    );

    await user.keyboard("{Enter}");

    expect(onSend).toHaveBeenCalledWith("/mcp");
    expect(composerText(textarea)).toBe("");
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("refreshes the warning when the Agent command catalog changes", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const view = renderWithI18n(
      <Composer onSend={onSend} isResponding={false} />,
    );
    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "/mcp");
    expect(
      textarea.querySelector("[data-unsupported-command='mcp']"),
    ).not.toBeNull();

    view.rerender(
      <Composer
        onSend={onSend}
        isResponding={false}
        availableCommands={[{ name: "mcp", description: "Manage MCP" }]}
      />,
    );

    await waitFor(() =>
      expect(
        textarea.querySelector("[data-unsupported-command='mcp']"),
      ).toBeNull(),
    );
  });

  it("shows discovered commands without judging typed ones by them", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <Composer
        onSend={vi.fn()}
        isResponding={false}
        availableCommands={[{ name: "stale", description: "Other agent's" }]}
        discoveredCommands={{
          agentRef: "official/claude",
          commands: [{ name: "review", description: "Review" }],
          isLoading: false,
        }}
      />,
    );
    const textarea = screen.getByRole("textbox");

    await user.type(textarea, "/");
    expect(await screen.findByRole("option", { name: /review/ })).toBeVisible();
    expect(
      screen.queryByRole("option", { name: /stale/ }),
    ).not.toBeInTheDocument();
    expect(screen.getByText("Agent 命令")).toBeVisible();

    await user.type(textarea, "mcp-tool");
    expect(textarea.querySelector(".composer-unsupported-command")).toBeNull();
  });

  it("explains unknown commands only once discovery has answered", async () => {
    const user = userEvent.setup();
    const unknown = { agentRef: "official/claude", commands: null };
    const view = renderWithI18n(
      <Composer
        onSend={vi.fn()}
        isResponding={false}
        availableCommands={null}
        discoveredCommands={{ ...unknown, isLoading: true }}
      />,
    );
    await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
    expect(
      within(screen.getByRole("listbox")).queryByRole("status"),
    ).not.toBeInTheDocument();

    view.rerender(
      <Composer
        onSend={vi.fn()}
        isResponding={false}
        availableCommands={null}
        discoveredCommands={{ ...unknown, isLoading: false }}
      />,
    );
    expect(
      within(screen.getByRole("listbox")).getByRole("status"),
    ).toBeVisible();
  });

  it("calls no reported command unsupported because the menu leaves it out", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <Composer
        onSend={vi.fn()}
        isResponding={false}
        availableCommands={[
          ...Array.from({ length: 500 }, (_, index) => ({
            name: `c${index}`,
            description: "",
          })),
          { name: "last", description: "" },
        ]}
      />,
    );
    const textarea = screen.getByRole("textbox");

    await user.type(textarea, "/last");
    expect(
      screen.queryByRole("option", { name: /last/ }),
    ).not.toBeInTheDocument();
    expect(textarea.querySelector(".composer-unsupported-command")).toBeNull();

    await user.type(textarea, "x");
    expect(
      textarea.querySelector("[data-unsupported-command='lastx']"),
    ).not.toBeNull();
  });

  it("explains a catalog the Agent has not reported instead of calling a command unsupported", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    renderWithI18n(
      <Composer
        onSend={onSend}
        isResponding={false}
        availableCommands={null}
      />,
    );
    const textarea = screen.getByRole("textbox");

    await user.type(textarea, "/mcp");

    const menu = await screen.findByRole("listbox", { name: "快捷操作" });
    expect(within(menu).getByRole("status")).toHaveTextContent(
      "执行一轮对话后，Agent 自带命令和 skill 才会显示",
    );
    expect(within(menu).queryByRole("option")).not.toBeInTheDocument();
    expect(textarea).not.toHaveAttribute("aria-activedescendant");
    expect(textarea.querySelector(".composer-unsupported-command")).toBeNull();

    // The notice is not a choice, so Enter still belongs to the message.
    await user.keyboard("{Enter}");
    expect(onSend).toHaveBeenCalledWith("/mcp");
  });

  it("tells namesake Skills apart by their origin tags in the slash menu", async () => {
    const user = userEvent.setup();
    const skill = {
      name: "archify",
      description: "Draws architecture",
      availability: "available",
    } as const;
    renderWithI18n(
      <Composer
        onSend={vi.fn()}
        isResponding={false}
        availableCommands={null}
        skills={[
          {
            ...skill,
            id: "skill-1",
            namespace: "local",
            source: { kind: "local" },
          },
          {
            ...skill,
            id: "plugin:marketplace.22222222/arch:archify",
            namespace: "marketplace.22222222/arch",
            source: {
              kind: "plugin",
              pluginId: "marketplace.22222222/arch",
              origin: {
                kind: "marketplace",
                sourceUrl: "https://github.com/obsismc/marketplace",
                label: "obsismc/marketplace",
              },
            },
          },
          {
            ...skill,
            id: "plugin:marketplace.22222222/diagrams:archify",
            namespace: "marketplace.22222222/diagrams",
            source: {
              kind: "plugin",
              pluginId: "marketplace.22222222/diagrams",
              origin: {
                kind: "marketplace",
                sourceUrl: "https://github.com/obsismc/marketplace",
                label: "obsismc/marketplace",
              },
            },
          },
        ]}
      />,
    );
    await user.type(screen.getByRole("textbox"), "/");

    const options = await screen.findAllByRole("option", { name: "archify" });
    // The accessible description keeps the Skill's purpose audible beside its origin.
    expect(
      options.map((option) => option.getAttribute("aria-description")),
    ).toEqual([
      "用户 · Draws architecture",
      "arch · obsismc/marketplace · Draws architecture",
      "diagrams · obsismc/marketplace · Draws architecture",
    ]);
    expect(
      options.map(
        (option) =>
          option.querySelector("[data-slot=origin-label]")?.textContent,
      ),
    ).toEqual([
      "用户",
      "arch · obsismc/marketplace",
      "diagrams · obsismc/marketplace",
    ]);
    // The digest-suffixed namespace is identity only and never reaches the menu.
    expect(screen.getByRole("listbox")).not.toHaveTextContent(/22222222/);

    await user.hover(options[2]!);
    expect(await screen.findByRole("tooltip")).toHaveTextContent(
      /archify.*Draws architecture.*diagrams · obsismc\/marketplace/,
    );
  });

  it("sends which namesake Skills were picked and keeps the picks when the send is refused", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn().mockRejectedValueOnce(new Error("refused"));
    const pluginSkillId = "plugin:marketplace.22222222/arch:archify";
    const skill = {
      name: "archify",
      description: "Draws architecture",
      availability: "available",
    } as const;
    renderWithI18n(
      <Composer
        onSend={onSend}
        isResponding={false}
        availableCommands={null}
        skills={[
          {
            ...skill,
            id: "skill-1",
            namespace: "local",
            source: { kind: "local" },
          },
          {
            ...skill,
            id: pluginSkillId,
            namespace: "marketplace.22222222/arch",
            source: {
              kind: "plugin",
              pluginId: "marketplace.22222222/arch",
              origin: {
                kind: "marketplace",
                sourceUrl: "https://github.com/obsismc/marketplace",
                label: "obsismc/marketplace",
              },
            },
          },
        ]}
      />,
    );
    const textarea = screen.getByRole("textbox");
    for (const index of [1, 0]) {
      await user.type(textarea, "/");
      const options = await screen.findAllByRole("option", { name: "archify" });
      await user.click(options[index]!);
    }
    const sent = [
      "$archify $archify",
      undefined,
      {
        skills: [
          { skillId: pluginSkillId, name: "archify" },
          { skillId: "skill-1", name: "archify" },
        ],
        agentText: "[skill 1: archify] [skill 2: archify]",
      },
    ];

    await user.keyboard("{Enter}");
    expect(onSend.mock.calls).toEqual([sent]);

    await waitFor(() =>
      expect(composerText(textarea)).toBe("$archify $archify "),
    );
    await user.click(textarea);
    await user.keyboard("{Enter}");
    expect(onSend.mock.calls).toEqual([sent, sent]);
    await flushComposerEffects();
  });

  describe("when a picked Skill is refused after the user moved on", () => {
    const pickedDoc = {
      type: "doc",
      content: [
        {
          type: "paragraph",
          content: [
            {
              type: "promptToken",
              attrs: { kind: "skill", name: "review", skillId: "gone" },
            },
          ],
        },
      ],
    };
    const image = {
      id: "image-1",
      name: "shot.png",
      size: 3,
      content: { type: "image" as const, mimeType: "image/png", data: "AAAA" },
    };
    const select = (sessionId: string) =>
      act(() =>
        useWorkspaceSelectionStore
          .getState()
          .selectSession(sessionId, "task-1", "project-1"),
      );
    const parked = (key: string) => useComposerInputStore.getState().byKey[key];

    /** Sends `$review` with an image from `sendKey` and returns how to refuse it later. */
    async function sendPicked(
      sendKey: string,
      open: () => void,
      withFile = false,
    ) {
      useComposerInputStore.getState().setInput(sendKey, {
        text: "$review",
        images: [image],
        doc: pickedDoc,
        ...(withFile
          ? {
              documents: [
                {
                  id: "full",
                  name: "full.pdf",
                  extension: "pdf",
                  size: 10,
                  result: selectPages(["paper"]),
                },
              ],
            }
          : {}),
      });
      select("elsewhere");
      let refuse: (error: unknown) => void = () => undefined;
      const sent = new Promise<void>((_resolve, reject) => {
        refuse = reject;
      });
      const onSend = vi.fn(() => sent);
      renderWithI18n(
        <Composer
          allowDocuments={withFile}
          onSend={onSend}
          isResponding={false}
        />,
      );
      const textarea = screen.getByRole("textbox");
      await flushComposerEffects();
      open();
      await flushComposerEffects();
      await userEvent.click(textarea);
      await userEvent.keyboard("{Enter}");
      expect(onSend).toHaveBeenCalledOnce();
      expect(parked(sendKey)).toBeUndefined();
      return {
        textarea,
        refuse: (createdSession?: string) =>
          act(async () => {
            const error = new RemoteContractError(
              {
                code: "selected_skill_unavailable",
                params: { skillName: "review", position: 1 },
                requestId: "00000000-0000-4000-8000-000000000000",
              },
              null,
            );
            if (createdSession !== undefined) {
              noteFailedSendSession(error, createdSession);
            }
            refuse(error);
            await sent.catch(() => undefined);
            // Let the async onSend wrapper propagate the refusal inside act.
            await Promise.resolve();
          }),
      };
    }

    beforeEach(() => {
      useComposerInputStore.getState().reset();
      useDraftSessionsStore.getState().clear();
    });

    it("parks text, image and pick on the conversation they were sent from", async () => {
      const { textarea, refuse } = await sendPicked("session-a", () =>
        select("session-a"),
      );
      select("session-b");
      await flushComposerEffects();

      await refuse();
      expect(composerText(textarea)).toBe("");

      select("session-a");
      await flushComposerEffects();
      await waitFor(() => expect(composerText(textarea)).toBe("$review"));
      expect(
        textarea.querySelector("[data-prompt-token='skill']"),
      ).toHaveAttribute("data-skill-id", "gone");
      expect(parked("session-a")?.images).toEqual([image]);
    });

    it("restores the skill, text, image and PDF together on refusal", async () => {
      const { textarea, refuse } = await sendPicked(
        "session-a",
        () => select("session-a"),
        true,
      );
      await refuse();
      await waitFor(() => expect(composerText(textarea)).toBe("$review"));
      expect(
        textarea.querySelector("[data-prompt-token='skill']"),
      ).toHaveAttribute("data-skill-id", "gone");
      expect(parked("session-a")?.images).toEqual([image]);
      expect(
        screen.getByRole("button", {
          name: /展开附件 full.pdf|Expand attachment full.pdf/,
        }),
      ).toBeInTheDocument();
    });

    it("keeps what the user typed there since", async () => {
      const { refuse } = await sendPicked("session-a", () =>
        select("session-a"),
      );
      select("session-b");
      await flushComposerEffects();
      const typedSince = { text: "something new", images: [] };
      useComposerInputStore.getState().setInput("session-a", typedSince);

      await refuse();

      expect(parked("session-a")).toEqual(typedSince);
    });

    it("keeps what the user typed next without leaving", async () => {
      const { textarea, refuse } = await sendPicked(
        "session-a",
        () => select("session-a"),
        true,
      );
      await userEvent.type(textarea, "next message");

      await refuse();

      expect(composerText(textarea)).toBe("next message");
      expect(parked("session-a")?.text).toBe("next message");
      expect(parked("session-a")?.documents).toBeUndefined();
    });

    it("parks a first message on the session its send created", async () => {
      const draftId = useDraftSessionsStore
        .getState()
        .ensureEmptyDraft({ projectId: "project-1", taskId: null });
      const draftKey = `draft:${draftId}`;
      const { refuse } = await sendPicked(draftKey, () =>
        act(() =>
          useWorkspaceSelectionStore
            .getState()
            .selectDraft(draftId, null, "project-1"),
        ),
      );
      select("session-b");
      await flushComposerEffects();

      await refuse("adopted-session");

      expect(parked(draftKey)).toBeUndefined();
      expect(parked("adopted-session")).toMatchObject({
        text: "$review",
        images: [image],
      });
    });
  });

  it("keeps the pending notice above the options and out of keyboard selection", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <Composer
        onSend={vi.fn()}
        isResponding={false}
        availableCommands={null}
        skills={[
          {
            id: "skill-1",
            namespace: "local",
            name: "code-review",
            description: "Review the current diff",
            source: { kind: "local" } as const,
            availability: "available",
          },
        ]}
      />,
    );
    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "/");

    const menu = await screen.findByRole("listbox", { name: "快捷操作" });
    const notice = within(menu).getByRole("status");
    const option = within(menu).getByRole("option", { name: "code-review" });
    expect(
      notice.compareDocumentPosition(option) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    await user.keyboard("{Enter}");
    expect(composerText(textarea)).toContain("code-review");
  });

  it("shows the pending notice in the plus menu until the catalog arrives", async () => {
    const user = userEvent.setup();
    const view = renderWithI18n(
      <Composer
        onSend={vi.fn()}
        isResponding={false}
        availableCommands={null}
      />,
    );
    await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
    expect(
      within(screen.getByRole("listbox")).getByRole("status"),
    ).toBeVisible();

    view.rerender(
      <Composer
        onSend={vi.fn()}
        isResponding={false}
        availableCommands={[{ name: "review", description: "Review" }]}
      />,
    );

    expect(await screen.findByRole("option", { name: /review/ })).toBeVisible();
    expect(
      within(screen.getByRole("listbox")).queryByRole("status"),
    ).not.toBeInTheDocument();
  });

  it.each(["/usr/bin/parser", "/.env", "@parser"])(
    "does not explain the pending catalog while typing %s",
    async (text) => {
      const user = userEvent.setup();
      renderWithI18n(
        <Composer
          onSend={vi.fn()}
          isResponding={false}
          availableCommands={null}
        />,
      );

      await user.type(screen.getByRole("textbox"), text);

      expect(
        screen.queryByText("执行一轮对话后，Agent 自带命令和 skill 才会显示"),
      ).not.toBeInTheDocument();
    },
  );

  it("does not mark a slash path as an unsupported command", async () => {
    const user = userEvent.setup();
    renderWithI18n(<Composer onSend={vi.fn()} isResponding={false} />);
    const textarea = screen.getByRole("textbox");

    await user.type(textarea, "/usr/bin/parser");

    expect(textarea.querySelector(".composer-unsupported-command")).toBeNull();
  });

  it("offers roles from the slash palette and inserts them as @ tokens", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <Composer
        onSend={vi.fn()}
        isResponding={false}
        roles={[
          {
            id: "designer",
            namespace: "ora",
            name: "designer",
            description: "Design roles",
          },
        ]}
      />,
    );

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "/");
    expect(
      await screen.findByRole("listbox", { name: "快捷操作" }),
    ).toBeVisible();
    expect(screen.getByRole("option", { name: "designer" })).toBeVisible();

    await user.click(screen.getByRole("option", { name: "designer" }));

    expect(composerText(textarea)).toBe("@designer ");
    await waitFor(() => expect(textarea).toHaveFocus());
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
  });

  it("opens the slash menu after existing prompt text", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <Composer
        onSend={vi.fn()}
        isResponding={false}
        availableCommands={[
          { name: "review", description: "Review current changes" },
        ]}
      />,
    );

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "hello /");
    expect(
      await screen.findByRole("listbox", { name: "快捷操作" }),
    ).toBeVisible();
  });

  it("keeps the keyboard-selected command inside the visible list", async () => {
    const user = userEvent.setup();
    const scrollIntoView = vi.fn();
    Object.defineProperty(HTMLElement.prototype, "scrollIntoView", {
      configurable: true,
      value: scrollIntoView,
    });
    renderWithI18n(
      <Composer
        onSend={() => {}}
        isResponding={false}
        availableCommands={Array.from({ length: 12 }, (_, index) => ({
          name: `command-${index}`,
          description: `Command ${index}`,
        }))}
      />,
    );

    await user.type(screen.getByRole("textbox"), "/");
    await user.click(
      await screen.findByRole("button", { name: "显示另外 7 项" }),
    );
    await user.keyboard(
      "{ArrowDown}{ArrowDown}{ArrowDown}{ArrowDown}{ArrowDown}{ArrowDown}{ArrowDown}{ArrowDown}",
    );

    expect(screen.getAllByRole("option")[8]).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(scrollIntoView).toHaveBeenLastCalledWith({ block: "nearest" });

    await user.click(screen.getByRole("button", { name: "收起" }));

    expect(screen.getAllByRole("option")).toHaveLength(6);
    expect(screen.getByRole("button", { name: "显示另外 7 项" })).toBeVisible();
  });

  it("does not scroll the action menu when the pointer retargets a row", async () => {
    const user = userEvent.setup();
    const scrollIntoView = vi.fn();
    Object.defineProperty(HTMLElement.prototype, "scrollIntoView", {
      configurable: true,
      value: scrollIntoView,
    });
    renderWithI18n(
      <Composer
        onSend={() => {}}
        isResponding={false}
        availableCommands={Array.from({ length: 12 }, (_, index) => ({
          name: `command-${index}`,
          description: `Command ${index}`,
        }))}
      />,
    );

    await user.type(screen.getByRole("textbox"), "/");
    const options = await screen.findAllByRole("option");
    scrollIntoView.mockClear();
    await user.hover(options[3]!);

    expect(options[3]).toHaveAttribute("aria-selected", "true");
    expect(scrollIntoView).not.toHaveBeenCalled();
  });

  it("opens the same grouped palette from plus and inserts a selected skill", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <Composer
        onSend={() => {}}
        isResponding={false}
        skills={[
          {
            id: "skill-1",
            namespace: "local",
            name: "code-review",
            description: "Review the current diff",
            source: { kind: "local" } as const,
            availability: "available",
          },
        ]}
        availableCommands={[{ name: "test", description: "Run tests" }]}
      />,
    );

    await user.click(screen.getByRole("button", { name: "打开快捷操作" }));

    expect(screen.getByText("Skills")).toBeVisible();
    expect(screen.getByText("Agent 命令")).toBeVisible();
    await user.keyboard("$code-rev");
    expect(screen.getByRole("option", { name: "code-review" })).toBeVisible();
    await user.clear(screen.getByRole("combobox", { name: "搜索快捷操作" }));
    await user.keyboard("DIFF");
    fireEvent.keyDown(screen.getByRole("combobox", { name: "搜索快捷操作" }), {
      key: "Enter",
      isComposing: true,
    });
    const composing = screen.getByRole("combobox", { name: "搜索快捷操作" });
    fireEvent.keyDown(composing, { key: "Enter", keyCode: 229 });
    fireEvent.keyDown(composing, { key: "Escape", isComposing: true });
    expect(composing).toHaveFocus();
    await user.click(screen.getByText("Skills"));
    expect(composing).toHaveFocus();
    expect(screen.queryByText("Agent 命令")).not.toBeInTheDocument();
    await user.click(screen.getByRole("option", { name: "code-review" }));

    expect(composerText(screen.getByRole("textbox"))).toBe("$code-review ");
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
  });

  it("filters plus actions independently of the draft and resets when dismissed", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    renderWithI18n(
      <Composer
        onSend={onSend}
        isResponding={false}
        availableCommands={[
          { name: "review", description: "Inspect changes" },
          { name: "test", description: "Run checks" },
        ]}
      />,
    );
    const editor = screen.getByRole("textbox");
    await user.type(editor, "draft ");
    const open = screen.getByRole("button", { name: "打开快捷操作" });
    await user.click(open);
    const search = screen.getByRole("combobox", { name: "搜索快捷操作" });
    expect(search).toHaveFocus();
    await user.keyboard("missing{Enter}");
    expect(screen.getByText("没有匹配的快捷操作")).toBeVisible();
    expect(screen.queryByRole("option")).not.toBeInTheDocument();
    expect(composerText(editor)).toBe("draft ");
    await user.clear(search);
    expect(screen.getByRole("option", { name: /review/ })).toBeVisible();
    await user.keyboard("test");
    // Reopen before the next animation frame. A delayed editor focus would steal the query.
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal("requestAnimationFrame", (fn: FrameRequestCallback) =>
      frames.push(fn),
    );
    await user.keyboard("{Escape}");
    expect(editor).toHaveFocus();
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
    await user.click(open);
    expect(screen.getByRole("combobox", { name: "搜索快捷操作" })).toHaveValue(
      "",
    );
    vi.unstubAllGlobals();
    act(() => {
      for (const frame of frames) frame(performance.now());
    });
    expect(
      screen.getByRole("combobox", { name: "搜索快捷操作" }),
    ).toHaveFocus();
    await user.keyboard("{ArrowDown}REV{Enter}");
    expect(composerText(editor)).toContain("/review");
    expect(onSend).not.toHaveBeenCalled();
  });

  it("searches collapsed commands by Chinese description and navigates only the matches", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <Composer
        isResponding={false}
        onSend={vi.fn()}
        availableCommands={[
          ...Array.from({ length: 6 }, (_, i) => ({
            name: "check" + i,
            description: "Check",
          })),
          { name: "summary", description: "生成摘要" },
          { name: "translate", description: "生成译文" },
        ]}
      />,
    );
    await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
    expect(screen.queryByRole("option", { name: /translate/ })).toBeNull();
    await user.keyboard(" 生成 ");
    expect(screen.getByRole("status")).toHaveTextContent("2 项");
    expect(screen.getAllByRole("option")).toHaveLength(2);
    await user.keyboard("{ArrowDown}");
    expect(
      screen.getByRole("option", { name: /translate/, selected: true }),
    ).toBeVisible();
    await user.keyboard("{Enter}");
    expect(composerText(screen.getByRole("textbox"))).toContain("/translate");
  });

  it("keeps a pending search when commands arrive and discards it on focus changes", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const view = renderWithI18n(
      <Composer
        onSend={onSend}
        isResponding={false}
        availableCommands={null}
      />,
    );
    const open = screen.getByRole("button", { name: "打开快捷操作" });
    const editor = screen.getByRole("textbox");
    await user.click(open);
    const search = screen.getByRole("combobox", { name: "搜索快捷操作" });
    await user.keyboard("/review");
    expect(search).not.toHaveAttribute("aria-activedescendant");
    expect(screen.getByText("没有匹配的快捷操作")).toBeVisible();
    view.rerender(
      <Composer
        onSend={onSend}
        isResponding={false}
        availableCommands={[
          { name: "test", description: "Test" },
          { name: "review", description: "检查" },
        ]}
      />,
    );
    expect(search).toHaveFocus();
    expect(search).toHaveValue("/review");
    expect(screen.getAllByRole("option")).toHaveLength(1);
    expect(search).toHaveAttribute(
      "aria-activedescendant",
      screen.getByRole("option", { name: "review" }).id,
    );
    await user.click(editor);
    expect(screen.queryByRole("listbox")).toBeNull();
    await user.click(open);
    await user.keyboard("test");
    await user.tab();
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(composerText(editor)).toBe("");
    await user.click(open);
    await user.click(open);
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(onSend).not.toHaveBeenCalled();
  });

  it("hides unavailable skills from the composer palette", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <Composer
        onSend={() => {}}
        isResponding={false}
        skills={[
          {
            id: "skill-1",
            namespace: "local",
            name: "code-review",
            description: "Review the current diff",
            source: { kind: "local" } as const,
            availability: "available",
          },
          {
            id: "skill-2",
            namespace: "local",
            name: "missing-skill",
            description: "Lost package",
            source: { kind: "local" } as const,
            availability: "unavailable",
          },
        ]}
        availableCommands={[]}
      />,
    );

    await user.click(screen.getByRole("button", { name: "打开快捷操作" }));

    expect(screen.getByRole("option", { name: "code-review" })).toBeVisible();
    expect(
      screen.queryByRole("option", { name: "missing-skill" }),
    ).not.toBeInTheDocument();
  });

  it("previews a selected image and sends it as ACP image content", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const view = renderWithI18n(
      <Composer onSend={onSend} isResponding={false} />,
    );
    const fileInput = view.container.querySelector(
      'input[type="file"]',
    ) as HTMLInputElement;

    await user.upload(
      fileInput,
      new File(["hello"], "diagram.png", { type: "image/png" }),
    );
    expect(
      await screen.findByRole("img", { name: "diagram.png" }),
    ).toBeVisible();

    await user.type(screen.getByRole("textbox"), "inspect this{Enter}");

    expect(onSend).toHaveBeenCalledWith("inspect this", [
      {
        data: "aGVsbG8=",
        mimeType: "image/png",
        uri: "diagram.png",
      },
    ]);
  });

  it("keeps documents separate from prompt tokens and sends only retained files", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const view = renderWithI18n(
      <Composer allowDocuments onSend={onSend} isResponding={false} />,
    );
    const picker = view.container.querySelector(
      'input[type="file"]',
    ) as HTMLInputElement;
    await user.upload(picker, [
      new File(["private"], "remove.txt"),
      new File(["row\n$test"], "notes.md"),
    ]);
    await screen.findByText(/2: \$test/);
    await user.click(
      screen.getByRole("button", {
        name: /移除附件 remove\.txt|Remove attachment remove\.txt/i,
      }),
    );
    await user.type(screen.getByRole("textbox"), "compare{Enter}");
    expect(onSend).toHaveBeenCalledWith(
      "compare",
      undefined,
      undefined,
      expect.objectContaining({
        summary: "📎 notes.md",
        payload: expect.stringContaining("notes.md"),
      }),
    );
    expect(onSend.mock.calls[0][3].payload).not.toContain("private");
    expect(onSend.mock.calls[0][3].payload).not.toContain("$test");
  });
  it.each([
    { leftWidth: 100, rightWidth: 200, fitWidth: 308 },
    // Both controls round up, but their combined width fits in 308.25px.
    { leftWidth: 100.59, rightWidth: 199.59, fitWidth: 308.25 },
  ])(
    "settles the session picker at $fitWidth px during stage scaling",
    ({ leftWidth, rightWidth, fitWidth }) => {
      const selector = vi
        .spyOn(picker, "ModelSelector")
        .mockImplementation(() => <span>Session picker</span>);
      let resize = () => {};
      vi.stubGlobal(
        "ResizeObserver",
        class {
          constructor(private callback: () => void) {}
          observe(node: Element) {
            if (node === footer || node.textContent?.includes("Session picker"))
              resize = this.callback;
          }
          disconnect() {}
          unobserve() {}
        },
      );
      let footer: HTMLElement | null = null;
      try {
        renderWithI18n(
          <Composer
            modelSelectorDisabled
            onSend={vi.fn()}
            isResponding={false}
          />,
        );
        const right = screen.getByText("Session picker").parentElement!;
        footer = right.parentElement!;
        const left = footer.firstElementChild!;
        let width = 300;
        const visible = () => right.textContent?.includes("Session picker");
        const required = () => (visible() ? rightWidth : 40);
        const available = () => Math.min(leftWidth, width - required() - 8);
        footer.style.columnGap = "8px";
        Object.defineProperty(footer, "clientWidth", {
          get: () => Math.round(width),
        });
        Object.defineProperty(left, "scrollWidth", {
          value: Math.round(leftWidth),
        });
        Object.defineProperty(left, "clientWidth", {
          get: () => Math.round(available()),
        });
        Object.defineProperty(right, "offsetWidth", {
          get: () => Math.round(required()),
        });
        left.getBoundingClientRect = () =>
          new DOMRect(0, 0, available() * 0.95, 30);
        right.getBoundingClientRect = () =>
          new DOMRect((width - required()) * 0.95, 0, required() * 0.95, 30);
        const checkStable = (nextWidth: number, expected: boolean) => {
          width = nextWidth;
          act(() => resize());
          expect(visible()).toBe(expected);
          const renders = selector.mock.calls.length;
          for (let i = 0; i < 3; i++) act(() => resize());
          expect(selector).toHaveBeenCalledTimes(renders);
          expect(visible()).toBe(expected);
        };
        checkStable(300, false);
        checkStable(fitWidth, true);
        const roundedTotal = Math.round(leftWidth) + 8 + Math.round(rightWidth);
        checkStable(roundedTotal - 1, true);
        checkStable(roundedTotal - 2, false);
        checkStable(roundedTotal - 1, true);
      } finally {
        selector.mockRestore();
      }
    },
  );

  it("sends the same automatic PDF page image after the footer hides the picker", async () => {
    const target = visionTarget(
      testedProvider,
      "m",
      { "space.ora/promptImage": true },
      { supportsVision: true },
    );
    const selector = vi
      .spyOn(picker, "ModelSelector")
      .mockImplementation(function Picker({ hidden, onVisionTarget }) {
        useLayoutEffect(() => onVisionTarget?.(target), [onVisionTarget]);
        return hidden ? null : <span>Visible picker</span>;
      });
    const renderPages = vi.fn().mockResolvedValue({
      images: [{ page: 1, data: "YWJj", size: 3 }],
      omitted: [],
    });
    vi.doMock("./pdf-attachment", () => ({ renderPages }));
    let resize = () => {};
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(private callback: () => void) {}
        observe(node: Element) {
          if (node.contains(screen.queryByText("Visible picker")))
            resize = this.callback;
        }
        disconnect() {}
        unobserve() {}
      },
    );
    try {
      const key = conversationKeyFor(
        useWorkspaceSelectionStore.getState().selection,
      );
      useComposerInputStore.getState().setInput(key, {
        text: "",
        images: [],
        documents: [
          {
            id: "full",
            name: "full.pdf",
            extension: "pdf",
            size: 10,
            source: new File(["pdf"], "full.pdf"),
            result: selectPages(["paper"]),
          },
        ],
      });
      const onSend = vi.fn();
      renderWithI18n(
        <Composer allowDocuments onSend={onSend} isResponding={false} />,
      );
      const send = screen.getByRole("button", {
        name: /发送消息|Send message/,
      });
      await waitFor(() => expect(renderPages).toHaveBeenCalledOnce());
      await waitFor(() => expect(send).toBeEnabled());
      const right = screen.getByText("Visible picker").parentElement!;
      Object.defineProperty(right.parentElement!, "clientWidth", {
        value: 100,
      });
      Object.defineProperty(right, "offsetWidth", { value: 200 });
      act(() => resize());
      expect(screen.queryByText("Visible picker")).toBeNull();
      await userEvent.click(send);
      expect(onSend.mock.calls[0][1]).toEqual([
        { type: "image", mimeType: "image/jpeg", data: "YWJj" },
      ]);
      expect(renderPages).toHaveBeenCalledOnce();
    } finally {
      selector.mockRestore();
      vi.doUnmock("./pdf-attachment");
    }
  });

  it("sends complete PDF text directly without a review checkbox", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const key = conversationKeyFor(
      useWorkspaceSelectionStore.getState().selection,
    );
    useComposerInputStore.getState().setInput(key, {
      text: "",
      images: [],
      documents: [
        {
          id: "full",
          name: "full.pdf",
          extension: "pdf",
          size: 10,
          result: selectPages(["whole", "paper"]),
        },
      ],
    });
    renderWithI18n(
      <Composer allowDocuments onSend={onSend} isResponding={false} />,
    );
    const toggle = screen.getByRole("button", {
      name: /展开附件 full.pdf|Expand attachment full.pdf/,
    });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    await user.click(toggle);
    expect(screen.queryByRole("checkbox")).toBeNull();
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );
    expect(onSend.mock.calls[0][3].payload).toContain("Page 2: paper");
  });
  it("requires fresh approval after each PDF mode or range change and excludes unselected pages", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const key = conversationKeyFor(
      useWorkspaceSelectionStore.getState().selection,
    );
    useComposerInputStore.getState().setInput(key, {
      text: "",
      images: [],
      documents: [
        {
          id: "pdf",
          extension: "pdf",
          name: "doc.pdf",
          size: 8000,
          result: selectPages(["one", "two", "private".repeat(19000)]),
        },
      ],
    });
    renderWithI18n(
      <Composer allowDocuments onSend={onSend} isResponding={false} />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent(/128,?000/);
    const toggle = screen.getByRole("button", {
      name: /展开附件 doc\.pdf|Expand attachment doc\.pdf/,
    });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("combobox")).toBeNull();
    await user.click(toggle);
    await user.selectOptions(screen.getAllByRole("combobox")[1], "2");
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    await user.click(toggle);
    expect(screen.getAllByRole("combobox")[1]).toHaveValue("2");
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    await user.click(screen.getByRole("checkbox"));
    expect(screen.getByRole("checkbox")).toBeChecked();
    await user.selectOptions(screen.getAllByRole("combobox")[2], "text");
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    await user.click(screen.getByRole("checkbox"));
    await user.selectOptions(screen.getAllByRole("combobox")[0], "2");
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    await user.type(screen.getByRole("textbox"), "read{Enter}");
    expect(onSend).not.toHaveBeenCalled();
    await user.click(screen.getByRole("checkbox"));
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );
    expect(onSend.mock.calls[0][3].summary).toContain("doc.pdf · PDF p.2–2/3");
    expect(onSend.mock.calls[0][3].payload).toContain("Page 2: two");
    expect(onSend.mock.calls[0][3].payload).not.toMatch(/private|Page 1:/);
  });
  it.each(["plus", "slash"])(
    "pins a single attachment picker outside the scrolling %s results",
    async (trigger) => {
      const user = userEvent.setup();
      const view = renderWithI18n(
        <Composer
          allowDocuments
          onSend={vi.fn()}
          isResponding={false}
          availableCommands={Array.from({ length: 15 }, (_, i) => ({
            name: "command-" + i,
            description: "Check",
          }))}
        />,
      );
      const editor = screen.getByRole("textbox");
      if (trigger === "plus")
        await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
      else await user.type(editor, "/");
      const menu = screen.getByRole("listbox");
      const picker = within(menu).getByRole("option", { name: "添加附件" });
      const results = within(menu).getByRole("group", {
        name: "Agent 命令",
      }).parentElement!;
      expect(results).not.toContainElement(picker);
      await user.click(screen.getByRole("button", { name: /显示另外/ }));
      expect(screen.getByRole("option", { name: "command-14" })).toBeVisible();
      const input =
        view.container.querySelector<HTMLInputElement>('input[type="file"]')!;
      const opened = vi.fn();
      input.addEventListener("click", opened);
      await user.keyboard("{ArrowUp}");
      expect(picker).toHaveAttribute("aria-selected", "true");
      await user.keyboard("{Enter}");
      expect(opened).toHaveBeenCalledTimes(1);
      expect(screen.queryByRole("listbox")).toBeNull();
      expect(editor).toHaveFocus();
      expect(composerText(editor)).toBe(trigger === "plus" ? "" : "/");
      await user.upload(input, new File(["memo"], "memo.txt"));
      await screen.findByText("1: memo");
      expect(composerText(editor)).toBe("");
    },
  );

  it("keeps the picker available without selecting it for an unrelated query", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const view = renderWithI18n(
      <Composer
        allowDocuments
        onSend={onSend}
        isResponding={false}
        availableCommands={[]}
      />,
    );
    const editor = screen.getByRole("textbox");
    await user.type(editor, "kept");
    await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
    const search = screen.getByRole("combobox", { name: "搜索快捷操作" });
    await user.paste("zzunknown");
    expect(search).toHaveValue("zzunknown");
    const input =
      view.container.querySelector<HTMLInputElement>('input[type="file"]')!;
    const opened = vi.fn();
    input.addEventListener("click", opened);
    await user.keyboard("{Enter}");
    expect(opened).not.toHaveBeenCalled();
    await user.tab({ shift: true });
    expect(screen.getByRole("button", { name: "添加附件" })).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(editor).toHaveFocus();
    expect(opened).toHaveBeenCalledTimes(1);
    expect(onSend).not.toHaveBeenCalled();
    expect(composerText(editor)).toBe("kept");
  });

  it.each(["editor", "search"])(
    "accepts pasted documents in the %s without copying query text into the draft",
    async (target) => {
      const user = userEvent.setup();
      const onSend = vi.fn();
      renderWithI18n(
        <Composer
          allowDocuments
          onSend={onSend}
          isResponding={false}
          availableCommands={[]}
        />,
      );
      const editor = screen.getByRole("textbox");
      await user.type(editor, "original");
      if (target === "search") {
        await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
        await user.keyboard("unrelated");
      }
      const field =
        target === "editor"
          ? editor
          : screen.getByRole("combobox", { name: "搜索快捷操作" });
      fireEvent.paste(field, {
        clipboardData: {
          files: [
            new File(["one"], "first.txt"),
            new File(["two"], "second.md"),
          ],
          getData: () => "",
        },
      });
      await screen.findByText("1: one");
      await screen.findByText("1: two");
      expect(screen.queryByRole("listbox")).toBeNull();
      expect(composerText(editor)).toBe("original");
      expect(onSend).not.toHaveBeenCalled();
    },
  );

  it("keeps a typed command when its name also matches the attachment description", async () => {
    const user = userEvent.setup();
    const view = renderWithI18n(
      <Composer
        allowDocuments
        isResponding={false}
        onSend={vi.fn()}
        availableCommands={[{ name: "pdf", description: "Review" }]}
      />,
    );
    const editor = screen.getByRole("textbox");
    await user.type(editor, "/pdf");
    await user.click(screen.getByRole("option", { name: "添加附件" }));
    await user.upload(
      view.container.querySelector<HTMLInputElement>('input[type="file"]')!,
      new File(["body"], "notes.txt"),
    );
    await screen.findByText("1: body");
    expect(composerText(editor)).toBe("/pdf");
  });

  it("fits the whole menu above a raised composer on resize", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <Composer allowDocuments isResponding={false} onSend={vi.fn()} />,
    );
    await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
    const menu = screen.getByRole("listbox").parentElement!;
    vi.spyOn(menu, "getBoundingClientRect").mockReturnValue(
      new DOMRect(0, 0, 320, 249),
    );
    fireEvent(window, new Event("resize"));
    expect(menu.style.maxHeight).toContain("249px");
    expect(menu).toContainElement(
      screen.getByRole("combobox", { name: "搜索快捷操作" }),
    );
    expect(menu).toContainElement(
      screen.getByRole("option", { name: "添加附件" }),
    );
  });

  it("returns focus when toggling plus and escaping from the pinned action", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <Composer allowDocuments isResponding={false} onSend={vi.fn()} />,
    );
    const editor = screen.getByRole("textbox");
    const plus = screen.getByRole("button", { name: "打开快捷操作" });
    await user.click(plus);
    await user.click(plus);
    expect(editor).toHaveFocus();
    await user.click(plus);
    await user.keyboard("nohits");
    await user.tab({ shift: true });
    await user.keyboard("{Escape}");
    expect(editor).toHaveFocus();
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("steers only on an explicit click and keeps Enter and Stop independent", async () => {
    const user = userEvent.setup();
    const steer = vi.fn().mockReturnValueOnce(true).mockReturnValue(false);
    const queue = vi.fn(() => true);
    const send = vi.fn(),
      stop = vi.fn();
    renderWithI18n(
      <Composer
        isResponding
        isStreaming
        onSend={send}
        onQueue={queue}
        onSteer={steer}
        onStop={stop}
      />,
    );
    const editor = screen.getByRole("textbox");
    await user.type(editor, "next{Enter}");
    expect(queue).toHaveBeenCalledWith("next");
    expect(steer).not.toHaveBeenCalled();
    await user.type(editor, "correct");
    await user.click(screen.getByRole("button", { name: "引导" }));
    expect(steer).toHaveBeenCalledWith("correct");
    expect(composerText(editor)).toBe("");
    await user.type(editor, "keep");
    await user.click(screen.getByRole("button", { name: "引导" }));
    expect(composerText(editor)).toBe("keep");
    expect(queue).toHaveBeenCalledTimes(1);
    expect(stop).not.toHaveBeenCalled();
    expect(send).not.toHaveBeenCalled();
  });

  it("queues text during a response and preserves the draft on refusal", async () => {
    const user = userEvent.setup();
    const send = vi.fn();
    const queue = vi.fn().mockReturnValueOnce(true).mockReturnValue(false);
    const stop = vi.fn();
    renderWithI18n(
      <Composer
        onQueue={queue}
        onSend={send}
        isResponding
        isStreaming
        onStop={stop}
      />,
    );
    const editor = screen.getByRole("textbox");
    await user.type(editor, "next");
    fireEvent.keyDown(editor, {
      key: "Enter",
      isComposing: true,
      keyCode: 229,
    });
    expect(queue).not.toHaveBeenCalled();
    await user.keyboard("{Enter}");
    expect(queue).toHaveBeenCalledWith("next");
    expect(composerText(editor)).toBe("");
    await user.type(editor, "keep{Enter}");
    expect(composerText(editor)).toBe("keep");
    expect(send).not.toHaveBeenCalled();
    expect(stop).not.toHaveBeenCalled();
  });

  it("keeps a document pasted into the next draft during an agent response", async () => {
    const user = userEvent.setup();
    const send = vi.fn();
    renderWithI18n(<Composer allowDocuments isResponding onSend={send} />);
    const editor = screen.getByRole("textbox");
    await user.type(editor, "next");
    fireEvent.paste(editor, {
      clipboardData: {
        files: [new File(["body"], "next.txt")],
        getData: () => "",
      },
    });
    await screen.findByText("1: body");
    expect(composerText(editor)).toBe("next");
    expect(send).not.toHaveBeenCalled();
  });

  it("preserves a cancelled slash query and ignores a picker result after switching conversations", async () => {
    const user = userEvent.setup();
    const view = renderWithI18n(
      <Composer allowDocuments isResponding={false} onSend={vi.fn()} />,
    );
    const editor = screen.getByRole("textbox");
    const input =
      view.container.querySelector<HTMLInputElement>('input[type="file"]')!;
    await user.type(editor, "draft /");
    await user.click(screen.getByRole("option", { name: "添加附件" }));
    fireEvent(input, new Event("cancel", { bubbles: true }));
    expect(composerText(editor)).toBe("draft /");
    await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
    await user.click(screen.getByRole("option", { name: "添加附件" }));
    act(() =>
      useWorkspaceSelectionStore
        .getState()
        .selectSession("picker-next", "task-1", "project-1"),
    );
    await flushComposerEffects();
    await user.upload(input, new File(["private"], "previous.txt"));
    expect(screen.queryByText("previous.txt")).toBeNull();
    expect(input.value).toBe("");
    expect(composerText(editor)).toBe("");
  });

  it.each(["file", "directory"] as const)(
    "references a tree %s, jumps to it, and preserves the path on retry",
    async (kind) => {
      const user = userEvent.setup();
      const send = vi
        .fn()
        .mockRejectedValueOnce(new Error("offline"))
        .mockResolvedValueOnce(undefined);
      const file = vi.fn();
      const folder = vi.fn();
      const path = "图表 2026";
      useWorkspaceSelectionStore
        .getState()
        .selectSession("tree", "task-1", "project-1");
      renderWithI18n(
        <PlatformProvider adapter={createStubPlatform()}>
          <TaskChangesNavigationProvider
            onOpenDiff={vi.fn()}
            onOpenWorkspaceFile={file}
            onOpenWorkspaceDirectory={folder}
          >
            <Composer taskId="task-1" onSend={send} isResponding={false} />
            <WorkspaceFilesView
              projectId="project-1"
              taskId="task-1"
              hideHeader
            />
          </TaskChangesNavigationProvider>
        </PlatformProvider>,
        {
          listWorkspaceDirectory: async () => ({
            path: "",
            entries: [{ name: path, path, kind, isSymbolicLink: false }],
          }),
        },
      );
      const row = await screen.findByRole("button", { name: /图表 2026/ });
      const editor = screen.getByRole("textbox", {
        name: /给 Ora 的消息|Message Ora/,
      });
      // JSDOM puts the file panel resize handle at every zero-coordinate mouse click.
      act(() => editor.focus());
      expect(editor).toHaveFocus();
      await user.keyboard("inspect this ");
      expect(composerText(editor)).toContain("inspect this");
      await user.pointer({ keys: "[MouseRight>]", target: row });
      await user.click(
        await screen.findByRole("menuitem", {
          name: /引用到对话|Reference in Chat/,
        }),
      );
      await waitFor(() =>
        expect(editor.querySelectorAll("[data-composer-file]")).toHaveLength(1),
      );
      expect(composerText(editor)).toContain("inspect");
      const chip = editor.querySelector<HTMLElement>("[data-composer-file]")!;
      expect(chip).toHaveAttribute("data-kind", kind);
      await user.click(chip);
      expect((kind === "file" ? file : folder).mock.calls[0][0]).toBe(path);
      expect(kind === "file" ? folder : file).not.toHaveBeenCalled();
      const submit = screen.getByRole("button", {
        name: /发送消息|Send message/,
      });
      await user.click(submit);
      await waitFor(() =>
        expect(editor.querySelectorAll("[data-composer-file]")).toHaveLength(1),
      );
      expect(send.mock.calls[0][0]).toBe("inspect this `图表 2026`");
      await user.click(submit);
      expect(send.mock.calls[1]).toEqual(send.mock.calls[0]);
      expect(editor.querySelector("[data-composer-file]")).toBeNull();
    },
  );

  it.each([
    "keep my draft",
    "keep my draft\n\n---",
    "keep my draft\n\n```ts\nconst x = 1;\n```",
  ])(
    "preserves selected draft %s when referencing a sidebar path and sends it once",
    async (draft) => {
      const user = userEvent.setup();
      const send = vi.fn();
      useWorkspaceSelectionStore
        .getState()
        .selectSession("sidebar", "task-1", "project-1");
      renderWithI18n(
        <Composer taskId="task-1" onSend={send} isResponding={false} />,
      );
      await flushComposerEffects();
      const editor = screen.getByRole("textbox");
      await user.click(editor);
      await user.paste(draft);
      const before = composerText(editor);
      if (draft.endsWith("---"))
        expect(editor.querySelector("hr")).not.toBeNull();
      await user.keyboard("{Control>}a{/Control}");
      expect(window.getSelection()?.toString()).toContain("keep my draft");
      act(() => {
        useComposerFileContextStore
          .getState()
          .addSelection("sidebar", { path: "docs/使用 说明.md", kind: "file" });
      });
      await flushComposerEffects();
      await waitFor(() =>
        expect(editor.querySelectorAll("[data-composer-file]")).toHaveLength(1),
      );
      expect(composerText(editor)).toContain(before);
      if (draft.endsWith("---"))
        expect(
          editor.querySelector(
            '[data-type="horizontalRule"] + p [data-composer-file]',
          ),
        ).not.toBeNull();
      if (draft.endsWith("```"))
        expect(
          editor.querySelector("pre + p [data-composer-file]"),
        ).not.toBeNull();
      await user.click(
        screen.getByRole("button", { name: /发送消息|Send message/ }),
      );
      expect(send).toHaveBeenCalledOnce();
      expect(send.mock.calls[0][0]).toContain("keep my draft");
      expect(send.mock.calls[0][0].split("docs/使用 说明.md")).toHaveLength(2);
    },
  );

  it("keeps extensionless drops as paths and discards a delayed reference after a conversation switch", async () => {
    const platform = createStubPlatform();
    let deliver!: Parameters<
      NonNullable<PlatformAdapter["subscribeChatDrop"]>
    >[0];
    platform.subscribeChatDrop = (listener) => {
      deliver = listener;
      return () => {};
    };
    const send = vi.fn();
    useWorkspaceSelectionStore
      .getState()
      .selectSession("drop-origin", "task-1", "project-1");
    renderWithI18n(
      <PlatformProvider adapter={platform}>
        <Composer allowDocuments isResponding={false} onSend={send} />
      </PlatformProvider>,
    );
    await flushComposerEffects();
    const editor = screen.getByRole("textbox");
    const previous = Object.getOwnPropertyDescriptor(
      document,
      "elementFromPoint",
    );
    Object.defineProperty(document, "elementFromPoint", {
      value: () => editor,
      configurable: true,
    });
    try {
      const read = vi.fn(async (index: number, referenceOnly?: boolean) => {
        if (!referenceOnly) throw new Error("unexpected byte read");
        return {
          kind: "file" as const,
          path: "C:/outside/" + (index ? "txt" : "png"),
        };
      });
      act(() =>
        deliver({ x: 1, y: 1, names: ["png", "txt"], overflow: false, read }),
      );
      await flushComposerEffects();
      expect(read.mock.calls).toEqual([
        [0, true],
        [1, true],
      ]);
      expect(editor.querySelectorAll("[data-composer-file]")).toHaveLength(2);
      let finish!: (value: { path: string; kind: "file" }) => void;
      const delayed = new Promise<{ path: string; kind: "file" }>((resolve) => {
        finish = resolve;
      });
      act(() =>
        deliver({
          x: 1,
          y: 1,
          names: ["private.xyz"],
          overflow: false,
          read: () => delayed,
        }),
      );
      act(() =>
        useWorkspaceSelectionStore
          .getState()
          .selectSession("drop-target", "task-2", "project-2"),
      );
      await flushComposerEffects();
      finish({ path: "C:/outside/private.xyz", kind: "file" });
      await flushComposerEffects();
      expect(composerText(screen.getByRole("textbox"))).toBe("");
      expect(screen.queryByText("private.xyz")).toBeNull();
      expect(send).not.toHaveBeenCalled();
    } finally {
      if (previous)
        Object.defineProperty(document, "elementFromPoint", previous);
      else Reflect.deleteProperty(document, "elementFromPoint");
    }
  });

  it("only reads native file drops inside the enabled composer and releases the subscription", async () => {
    const user = userEvent.setup();
    const platform = createStubPlatform();
    const unsubscribe = vi.fn();
    type Listener = Parameters<
      NonNullable<PlatformAdapter["subscribeChatDrop"]>
    >[0];
    let deliver!: Listener;
    let hover!: (point: { x: number; y: number } | null) => void;
    platform.locationActions.resolveWorkspaceCwd = vi.fn(async () => "C:/work");
    platform.subscribeChatDrop = (listener, onHover) => {
      hover = onHover!;
      deliver = listener;
      return unsubscribe;
    };
    const onSend = vi.fn();
    const renderComposer = (disabled: boolean) => (
      <PlatformProvider adapter={platform}>
        <Composer
          allowDocuments
          disabled={disabled}
          workspaceId="drop-workspace"
          isResponding={false}
          onSend={onSend}
        />
      </PlatformProvider>
    );
    const view = renderWithI18n(renderComposer(true));
    const hit = vi.fn(() => document.body as Element);
    const previous = Object.getOwnPropertyDescriptor(
      document,
      "elementFromPoint",
    );
    Object.defineProperty(document, "elementFromPoint", {
      value: hit,
      configurable: true,
    });
    try {
      const read = vi.fn(async (index: number) => {
        if (index === 2)
          return { path: "C:/work/unsupported.exe", kind: "file" as const };
        if (index === 3)
          return { path: "C:/work/资料.pdf", kind: "directory" as const };
        if (index === 1) throw new Error("Unavailable");
        return new TextEncoder().encode("native text").buffer;
      });
      const drop = {
        x: 10,
        y: 20,
        names: ["native.txt", "failed.txt", "unsupported.exe", "资料.pdf"],
        overflow: false,
        read,
      };
      act(() => deliver(drop));
      expect(hit).not.toHaveBeenCalled();
      view.rerender(renderComposer(false));
      act(() => deliver(drop));
      expect(hit).toHaveBeenCalledWith(10, 20);
      expect(read).not.toHaveBeenCalled();
      await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
      const composer = view.container.querySelector('[data-slot="composer"]');
      act(() => hover(drop));
      expect(composer).not.toHaveAttribute("data-drag-over");
      hit.mockReturnValue(screen.getByRole("textbox"));
      act(() => hover(drop));
      expect(composer).toHaveAttribute("data-drag-over");
      expect(read).not.toHaveBeenCalled();
      act(() => hover(null));
      expect(composer).not.toHaveAttribute("data-drag-over");
      act(() => hover(drop));
      act(() => deliver(drop));
      expect(composer).not.toHaveAttribute("data-drag-over");
      await screen.findByText("1: native text");
      expect(read.mock.calls).toEqual([
        [0, false],
        [1, false],
        [2, true],
        [3, false],
      ]);
      expect(composerText(screen.getByRole("textbox"))).toContain(
        "unsupported.exe",
      );
      expect(composerText(screen.getByRole("textbox"))).toContain("资料.pdf");
      expect(
        screen.getByRole("textbox").querySelectorAll("[data-composer-file]"),
      ).toHaveLength(2);
      expect(screen.queryByRole("listbox")).toBeNull();
      expect(screen.getByText("failed.txt")).toBeVisible();
      expect(screen.getByText("unsupported.exe")).toBeVisible();
      expect(
        screen
          .getByRole("textbox")
          .querySelector('[data-composer-file="资料.pdf"]'),
      ).toHaveAttribute("data-kind", "directory");
      expect(composerText(screen.getByRole("textbox"))).not.toContain(
        "C:/work/",
      );
      expect(onSend).not.toHaveBeenCalled();
      view.unmount();
      expect(unsubscribe).toHaveBeenCalledTimes(1);
    } finally {
      if (previous)
        Object.defineProperty(document, "elementFromPoint", previous);
      else Reflect.deleteProperty(document, "elementFromPoint");
    }
  });

  it.each(["disabled", "responding"])(
    "does not accept file drops while %s",
    async (state) => {
      const view = renderWithI18n(
        <Composer
          allowDocuments
          disabled={state === "disabled"}
          isResponding={state === "responding"}
          onSend={vi.fn()}
        />,
      );
      const file = new File(["unused"], "ignored.txt");
      fireEvent.drop(view.container.querySelector('[data-slot="composer"]')!, {
        dataTransfer: { files: [file] },
      });
      expect(screen.queryByText("ignored.txt")).toBeNull();
      expect(
        screen.getByRole("button", { name: "打开快捷操作" }),
      ).toBeDisabled();
    },
  );

  it("enforces the same ten-file limit across paste and drop without losing existing attachments", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const view = renderWithI18n(
      <Composer allowDocuments isResponding={false} onSend={onSend} />,
    );
    const editor = screen.getByRole("textbox");
    const files = Array.from(
      { length: 10 },
      (_, index) => new File(["fixture " + index], "note-" + index + ".txt"),
    );
    fireEvent.paste(editor, { clipboardData: { files, getData: () => "" } });
    await screen.findByText("1: fixture 9");
    fireEvent.drop(view.container.querySelector('[data-slot="composer"]')!, {
      dataTransfer: { files: [new File(["overflow"], "extra.txt")] },
    });
    expect(
      await screen.findByText(/每条消息最多 10 份附件/),
    ).toBeInTheDocument();
    expect(
      screen.getAllByRole("button", { name: /移除附件 note-/ }),
    ).toHaveLength(10);
    await user.type(editor, "check{Enter}");
    expect(onSend).not.toHaveBeenCalled();
    await user.click(
      screen.getByRole("button", { name: "移除附件 extra.txt" }),
    );
    await user.click(screen.getByRole("button", { name: "发送消息" }));
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(onSend.mock.calls[0][3].payload).not.toContain("overflow");
  });
  it("blocks failed drops without discarding valid siblings", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const view = renderWithI18n(
      <Composer allowDocuments onSend={onSend} isResponding={false} />,
    );
    await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
    fireEvent.drop(view.container.querySelector('[data-slot="composer"]')!, {
      dataTransfer: {
        files: [new File(["ok"], "good.txt"), new File(["x"], "bad.xls")],
      },
    });
    await screen.findByText("1: ok");
    expect(screen.queryByRole("listbox")).toBeNull();
    await user.type(screen.getByRole("textbox"), "check{Enter}");
    expect(onSend).not.toHaveBeenCalled();
    await user.click(
      screen.getByRole("button", {
        name: /移除附件 bad\.xls|Remove attachment bad\.xls/i,
      }),
    );
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );
    expect(onSend).toHaveBeenCalledTimes(1);
  });
  it("restores attachments on rejection without duplicating their text", async () => {
    const user = userEvent.setup();
    const onSend = vi
      .fn()
      .mockRejectedValueOnce(new Error("refused"))
      .mockResolvedValueOnce(undefined);
    const view = renderWithI18n(
      <Composer allowDocuments onSend={onSend} isResponding={false} />,
    );
    await user.upload(
      view.container.querySelector<HTMLInputElement>('input[type="file"]')!,
      new File(["retained"], "facts.txt"),
    );
    await screen.findByText("1: retained");
    await user.type(screen.getByRole("textbox"), "retry{Enter}");
    await screen.findByText("1: retained");
    expect(composerText(screen.getByRole("textbox"))).toBe("retry");
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );
    expect(onSend.mock.calls[1]).toEqual(onSend.mock.calls[0]);
    expect(screen.queryByText("facts.txt")).toBeNull();
  });
  it("pastes a clipboard image into the attachment list", async () => {
    const onSend = vi.fn();
    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    const image = new File(["clipboard"], "clipboard.png", {
      type: "image/png",
    });

    fireEvent.paste(textarea, {
      clipboardData: {
        files: [image],
        getData: () => "",
      },
    });

    expect(
      await screen.findByRole("img", { name: "clipboard.png" }),
    ).toBeVisible();
    expect(composerText(textarea)).toBe("");
    expect(onSend).not.toHaveBeenCalled();
  });

  it("pastes clipboard text alongside an image instead of dropping the text", async () => {
    const onSend = vi.fn();
    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    const image = new File(["clipboard"], "clipboard.png", {
      type: "image/png",
    });

    fireEvent.paste(textarea, {
      clipboardData: {
        files: [image],
        getData: (type: string) =>
          type === "text/plain" ? "**pasted** note" : "",
      },
    });

    expect(
      await screen.findByRole("img", { name: "clipboard.png" }),
    ).toBeVisible();
    await waitFor(() => {
      expect(composerText(textarea)).toContain("pasted");
      expect(textarea.querySelector("strong, b")).not.toBeNull();
    });
    expect(onSend).not.toHaveBeenCalled();
  });

  it("restores unsent text when switching between persisted sessions", async () => {
    const user = userEvent.setup();
    useComposerInputStore.getState().reset();
    useWorkspaceSelectionStore
      .getState()
      .selectSession("session-a", "task-1", "project-1");

    renderWithI18n(<Composer onSend={vi.fn()} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "parked on A");

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-b", "task-1", "project-1");
    });
    await flushComposerEffects();
    expect(composerText(textarea)).toBe("");

    await user.type(textarea, "on B");
    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-a", "task-1", "project-1");
    });
    await flushComposerEffects();
    expect(composerText(textarea)).toBe("parked on A");

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-b", "task-1", "project-1");
    });
    await flushComposerEffects();
    expect(composerText(textarea)).toBe("on B");
  });

  it("does not park the leaving session's editor onto the next session key before hydrate", async () => {
    const user = userEvent.setup();
    useComposerInputStore.getState().reset();
    useWorkspaceSelectionStore
      .getState()
      .selectSession("session-a", "task-1", "project-1");

    renderWithI18n(<Composer onSend={vi.fn()} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "content on A");

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-b", "task-1", "project-1");
    });

    expect(useComposerInputStore.getState().byKey["session-a"]?.text).toBe(
      "content on A",
    );
    expect(useComposerInputStore.getState().byKey["session-b"]).toBeUndefined();

    await flushComposerEffects();
    expect(composerText(textarea)).toBe("");
  });

  it("restores file and skill chips (not inline code) when switching sessions", async () => {
    useComposerInputStore.getState().reset();
    const parkedDoc = {
      type: "doc",
      content: [
        {
          type: "paragraph",
          content: [
            {
              type: "promptToken",
              attrs: { kind: "skill", name: "code-review" },
            },
            { type: "text", text: " " },
            {
              type: "composerFile",
              attrs: {
                path: "src/app.ts",
                startLine: null,
                endLine: null,
                kind: "file",
              },
            },
            { type: "text", text: " " },
            {
              type: "composerFile",
              attrs: {
                path: "src",
                startLine: null,
                endLine: null,
                kind: "directory",
              },
            },
            { type: "text", text: " " },
            {
              type: "promptToken",
              attrs: { kind: "command", name: "test" },
            },
            { type: "text", text: " " },
          ],
        },
      ],
    };
    useComposerInputStore.getState().setInput("session-a", {
      text: "$code-review `src/app.ts` `src` /test ",
      images: [],
      doc: parkedDoc,
    });
    useWorkspaceSelectionStore
      .getState()
      .selectSession("session-b", "task-1", "project-1");

    renderWithI18n(<Composer onSend={vi.fn()} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await flushComposerEffects();
    expect(composerText(textarea)).toBe("");

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-a", "task-1", "project-1");
    });
    await flushComposerEffects();

    await waitFor(() => {
      expect(
        textarea.querySelector("[data-prompt-token='skill']"),
      ).not.toBeNull();
      expect(
        textarea.querySelector("[data-composer-file='src/app.ts']"),
      ).not.toBeNull();
      expect(textarea.querySelector("code")).toBeNull();
      const dirChip = textarea.querySelector("[data-composer-file='src']");
      expect(dirChip).not.toBeNull();
      expect(dirChip).toHaveAttribute("data-kind", "directory");
      expect(
        textarea.querySelector("[data-prompt-token='command']"),
      ).not.toBeNull();
    });
  });

  it("rebuilds path and $skill chips from parked text when TipTap doc is missing", async () => {
    useComposerInputStore.getState().reset();
    useComposerInputStore.getState().setInput("session-a", {
      text: "see `src/app.ts` and $code-review",
      images: [],
    });
    useWorkspaceSelectionStore
      .getState()
      .selectSession("session-b", "task-1", "project-1");

    renderWithI18n(<Composer onSend={vi.fn()} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await flushComposerEffects();

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-a", "task-1", "project-1");
    });
    await flushComposerEffects();

    await waitFor(() => {
      expect(
        textarea.querySelector("[data-composer-file='src/app.ts']"),
      ).not.toBeNull();
      expect(
        textarea.querySelector("[data-prompt-token='skill']"),
      ).not.toBeNull();
      expect(textarea.querySelector("code")).toBeNull();
    });
  });

  it("keeps parked images isolated when switching sessions", async () => {
    const user = userEvent.setup();
    useComposerInputStore.getState().reset();
    useWorkspaceSelectionStore
      .getState()
      .selectSession("session-a", "task-1", "project-1");

    renderWithI18n(<Composer onSend={vi.fn()} isResponding={false} />);
    const fileInput = document.querySelector(
      'input[type="file"]',
    ) as HTMLInputElement;

    await user.upload(
      fileInput,
      new File(["a-bytes"], "a.png", { type: "image/png" }),
    );
    expect(await screen.findByRole("img", { name: "a.png" })).toBeVisible();

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-b", "task-1", "project-1");
    });
    await flushComposerEffects();
    expect(screen.queryByRole("img", { name: "a.png" })).toBeNull();

    await user.upload(
      fileInput,
      new File(["b-bytes"], "b.png", { type: "image/png" }),
    );
    expect(await screen.findByRole("img", { name: "b.png" })).toBeVisible();

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-a", "task-1", "project-1");
    });
    await flushComposerEffects();
    expect(await screen.findByRole("img", { name: "a.png" })).toBeVisible();
    expect(screen.queryByRole("img", { name: "b.png" })).toBeNull();
  });

  it("hydrates independently when switching between task-only surfaces", async () => {
    const user = userEvent.setup();
    useComposerInputStore.getState().reset();
    useWorkspaceSelectionStore.getState().selectTask("task-a", "project-1");

    renderWithI18n(<Composer onSend={vi.fn()} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await flushComposerEffects();
    await user.type(textarea, "parked on task A");

    act(() => {
      useWorkspaceSelectionStore.getState().selectTask("task-b", "project-1");
    });
    await flushComposerEffects();
    expect(composerText(textarea)).toBe("");
    await user.type(textarea, "task B");

    act(() => {
      useWorkspaceSelectionStore.getState().selectTask("task-a", "project-1");
    });
    await flushComposerEffects();
    expect(composerText(textarea)).toBe("parked on task A");
  });

  it("keeps typed draft text when leaving and returning to a draft", async () => {
    const user = userEvent.setup();
    useComposerInputStore.getState().reset();
    useDraftSessionsStore.getState().clear();
    const draftId = useDraftSessionsStore.getState().ensureEmptyDraft({
      projectId: "project-1",
      taskId: null,
    });
    useWorkspaceSelectionStore
      .getState()
      .selectDraft(draftId, null, "project-1");

    renderWithI18n(<Composer onSend={vi.fn()} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await flushComposerEffects();
    await user.type(textarea, "draft note");

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-a", "task-1", "project-1");
    });
    await flushComposerEffects();
    expect(composerText(textarea)).toBe("");
    expect(
      useDraftSessionsStore.getState().drafts.find((d) => d.id === draftId)
        ?.text,
    ).toBe("draft note");

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectDraft(draftId, null, "project-1");
    });
    await flushComposerEffects();
    expect(composerText(textarea)).toBe("draft note");
  });

  it("clears parked input after send so a later return stays empty", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    useComposerInputStore.getState().reset();
    useWorkspaceSelectionStore
      .getState()
      .selectSession("session-a", "task-1", "project-1");

    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await flushComposerEffects();
    await user.type(textarea, "send me{Enter}");
    expect(onSend).toHaveBeenCalledWith("send me");
    expect(useComposerInputStore.getState().byKey["session-a"]).toBeUndefined();

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-b", "task-1", "project-1");
    });
    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-a", "task-1", "project-1");
    });
    await flushComposerEffects();
    expect(composerText(textarea)).toBe("");
  });

  it("restores composer text when onSend rejects on the same surface", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn(() =>
      Promise.reject(new Error("session start failed")),
    );
    useComposerInputStore.getState().reset();
    useDraftSessionsStore.getState().clear();
    const draftId = useDraftSessionsStore.getState().ensureEmptyDraft({
      projectId: "project-1",
      taskId: null,
    });
    useWorkspaceSelectionStore
      .getState()
      .selectDraft(draftId, null, "project-1");

    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "try again{Enter}");

    expect(onSend).toHaveBeenCalledWith("try again");
    await waitFor(() => expect(composerText(textarea)).toBe("try again"));
    expect(
      useComposerInputStore.getState().byKey[`draft:${draftId}`]?.text,
    ).toBe("try again");
  });

  it("restores composer text when onSend throws synchronously", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn(() => {
      throw new Error("sync failure");
    });
    useComposerInputStore.getState().reset();
    useWorkspaceSelectionStore
      .getState()
      .selectSession("session-a", "task-1", "project-1");

    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "restore me{Enter}");

    expect(onSend).toHaveBeenCalledWith("restore me");
    await waitFor(() => expect(composerText(textarea)).toBe("restore me"));
  });

  it("restores composer text when onSend abandons without a hard failure", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn(() => Promise.reject(new DraftSendAbandonedError()));
    useComposerInputStore.getState().reset();
    useDraftSessionsStore.getState().clear();
    const draftId = useDraftSessionsStore.getState().ensureEmptyDraft({
      projectId: "project-1",
      taskId: null,
    });
    useWorkspaceSelectionStore
      .getState()
      .selectDraft(draftId, null, "project-1");

    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "stopped{Enter}");

    await waitFor(() => expect(composerText(textarea)).toBe("stopped"));
  });

  it("does not paint an abandoned send onto a different conversation", async () => {
    const user = userEvent.setup();
    let rejectSend!: (error: Error) => void;
    let sendPromise!: Promise<void>;
    const onSend = vi.fn(() => {
      sendPromise = new Promise<void>((_resolve, reject) => {
        rejectSend = reject;
      });
      return sendPromise;
    });
    useComposerInputStore.getState().reset();
    useDraftSessionsStore.getState().clear();
    const draftA = useDraftSessionsStore.getState().ensureEmptyDraft({
      projectId: "project-1",
      taskId: null,
    });
    useDraftSessionsStore.getState().updateContent(draftA, { text: "keep" });
    const draftB = useDraftSessionsStore.getState().ensureEmptyDraft({
      projectId: "project-1",
      taskId: null,
    });
    useWorkspaceSelectionStore
      .getState()
      .selectDraft(draftA, null, "project-1");

    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await user.clear(textarea);
    await user.type(textarea, "abandoned{Enter}");
    expect(onSend).toHaveBeenCalledOnce();

    // Switch away before the send settles; restore must not touch draft B.
    await act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectDraft(draftB, null, "project-1");
    });
    await flushComposerEffects();
    await waitFor(() => expect(composerText(textarea)).toBe(""));

    // Mirror workspace-view's abandon repark onto the original draft only.
    await act(async () => {
      reparkDraftComposerContent({
        draftId: draftA,
        text: "abandoned",
      });
      rejectSend(new DraftSendAbandonedError());
      await sendPromise.then(
        () => undefined,
        () => undefined,
      );
      await Promise.resolve();
    });

    expect(
      useComposerInputStore.getState().byKey[`draft:${draftA}`]?.text,
    ).toBe("abandoned");
    expect(composerText(textarea)).toBe("");
    expect(
      useComposerInputStore.getState().byKey[`draft:${draftB}`],
    ).toBeUndefined();
  });

  it("keeps TipTap doc on the draft park after abandon away from the send surface", async () => {
    const user = userEvent.setup();
    let rejectSend!: (error: Error) => void;
    let sendPromise!: Promise<void>;
    const onSend = vi.fn(() => {
      sendPromise = new Promise<void>((_resolve, reject) => {
        rejectSend = reject;
      });
      return sendPromise;
    });
    useComposerInputStore.getState().reset();
    useDraftSessionsStore.getState().clear();
    const draftId = useDraftSessionsStore.getState().ensureEmptyDraft({
      projectId: "project-1",
      taskId: null,
    });
    useWorkspaceSelectionStore
      .getState()
      .selectDraft(draftId, null, "project-1");

    renderWithI18n(
      <Composer
        onSend={onSend}
        isResponding={false}
        skills={[
          {
            id: "skill-1",
            namespace: "local",
            name: "code-review",
            description: "Review",
            source: { kind: "local" } as const,
            availability: "available",
          },
        ]}
        availableCommands={[{ name: "test", description: "Run tests" }]}
      />,
    );
    const textarea = screen.getByRole("textbox");
    await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
    await user.click(screen.getByRole("option", { name: "code-review" }));
    expect(
      textarea.querySelector("[data-prompt-token='skill']"),
    ).not.toBeNull();
    await user.type(textarea, "/");
    await user.click(await screen.findByRole("option", { name: "test" }));
    expect(
      textarea.querySelector("[data-prompt-token='command']"),
    ).not.toBeNull();

    await user.keyboard("{Enter}");
    expect(onSend).toHaveBeenCalledOnce();

    await act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-other", "task-1", "project-1");
    });
    await flushComposerEffects();

    await act(async () => {
      reparkDraftComposerContent({
        draftId,
        text: "$code-review /test ",
      });
      rejectSend(new DraftSendAbandonedError());
      await sendPromise.then(
        () => undefined,
        () => undefined,
      );
      await Promise.resolve();
    });

    const parked = useComposerInputStore.getState().byKey[`draft:${draftId}`];
    expect(parked?.doc).toBeDefined();
    const serialized = JSON.stringify(parked?.doc);
    expect(serialized).toContain("promptToken");
    expect(serialized).toContain("code-review");
    expect(serialized).toContain("test");

    await act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectDraft(draftId, null, "project-1");
    });
    await flushComposerEffects();
    await waitFor(() => {
      expect(
        textarea.querySelector("[data-prompt-token='skill']"),
      ).not.toBeNull();
      expect(
        textarea.querySelector("[data-prompt-token='command']"),
      ).not.toBeNull();
    });
  });

  it("does not reopen the @ menu when hydrating a parked @ query", async () => {
    useComposerInputStore.getState().reset();
    useComposerInputStore.getState().setInput("session-a", {
      text: "look at @fi",
      images: [],
      doc: {
        type: "doc",
        content: [
          {
            type: "paragraph",
            content: [{ type: "text", text: "look at @fi" }],
          },
        ],
      },
    });
    useWorkspaceSelectionStore
      .getState()
      .selectSession("session-b", "task-1", "project-1");

    renderWithI18n(<Composer onSend={vi.fn()} isResponding={false} />);
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-a", "task-1", "project-1");
    });

    await waitFor(() =>
      expect(composerText(screen.getByRole("textbox"))).toBe("look at @fi"),
    );
    await flushComposerEffects();
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
  });

  it("injects explorer file chips only into the conversation that queued them", async () => {
    useComposerInputStore.getState().reset();
    useComposerFileContextStore.setState({ pendingByConversation: {} });
    useWorkspaceSelectionStore
      .getState()
      .selectSession("session-a", "task-1", "project-1");

    renderWithI18n(
      <Composer taskId="task-1" onSend={vi.fn()} isResponding={false} />,
    );
    const textarea = screen.getByRole("textbox");
    await flushComposerEffects();

    await act(async () => {
      useComposerFileContextStore.getState().addSelection("session-a", {
        path: "src/only-a.ts",
        startLine: 1,
        endLine: 2,
      });
      await Promise.resolve();
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(
        textarea.querySelector("[data-composer-file='src/only-a.ts']"),
      ).not.toBeNull(),
    );
    expect(
      useComposerFileContextStore.getState().pendingByConversation["session-a"],
    ).toBeUndefined();
    expectNoComposerInjectError();

    act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-b", "task-1", "project-1");
    });
    await flushComposerEffects();
    expect(
      screen
        .getByRole("textbox")
        .querySelector("[data-composer-file='src/only-a.ts']"),
    ).toBeNull();

    act(() => {
      useComposerFileContextStore.getState().addSelection("session-a", {
        path: "src/queued-for-a.ts",
        startLine: 3,
        endLine: 3,
      });
    });
    await flushComposerEffects();
    // Queued for A while viewing B must not land on B.
    expect(
      screen.getByRole("textbox").querySelector("[data-composer-file]"),
    ).toBeNull();
    expect(
      useComposerFileContextStore.getState().pendingByConversation["session-a"],
    ).toEqual([{ path: "src/queued-for-a.ts", startLine: 3, endLine: 3 }]);
    expect(
      useComposerFileContextStore.getState().pendingByConversation["session-b"],
    ).toBeUndefined();
  });

  it("injects each quoted range once under Strict Mode", async () => {
    useComposerInputStore.getState().reset();
    useComposerFileContextStore.setState({ pendingByConversation: {} });
    useWorkspaceSelectionStore
      .getState()
      .selectSession("session-a", "task-1", "project-1");

    renderWithI18n(
      <StrictMode>
        <Composer taskId="task-1" onSend={vi.fn()} isResponding={false} />
      </StrictMode>,
    );
    const textarea = screen.getByRole("textbox");
    await flushComposerEffects();

    await act(async () => {
      useComposerFileContextStore.getState().addSelection("session-a", {
        path: "src/once.ts",
        startLine: 4,
        endLine: 6,
      });
      await Promise.resolve();
      await Promise.resolve();
    });

    await waitFor(() =>
      expect(
        textarea.querySelectorAll("[data-composer-file='src/once.ts']"),
      ).toHaveLength(1),
    );
    expect(
      useComposerFileContextStore.getState().pendingByConversation["session-a"],
    ).toBeUndefined();
    expectNoComposerInjectError();
  });

  it("does not replay a prior quote when a second range is queued", async () => {
    useComposerInputStore.getState().reset();
    useComposerFileContextStore.setState({ pendingByConversation: {} });
    useWorkspaceSelectionStore
      .getState()
      .selectSession("session-a", "task-1", "project-1");

    renderWithI18n(
      <Composer taskId="task-1" onSend={vi.fn()} isResponding={false} />,
    );
    const textarea = screen.getByRole("textbox");
    await flushComposerEffects();

    await act(async () => {
      useComposerFileContextStore.getState().addSelection("session-a", {
        path: "src/first.ts",
        startLine: 1,
        endLine: 1,
      });
      await Promise.resolve();
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(
        textarea.querySelector("[data-composer-file='src/first.ts']"),
      ).not.toBeNull(),
    );

    await act(async () => {
      useComposerFileContextStore.getState().addSelection("session-a", {
        path: "src/second.ts",
        startLine: 2,
        endLine: 2,
      });
      await Promise.resolve();
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(
        textarea.querySelector("[data-composer-file='src/second.ts']"),
      ).not.toBeNull(),
    );
    expect(
      textarea.querySelectorAll("[data-composer-file='src/first.ts']"),
    ).toHaveLength(1);
    expect(
      textarea.querySelectorAll("[data-composer-file='src/second.ts']"),
    ).toHaveLength(1);
    expectNoComposerInjectError();
  });

  it("does not restore an abandoned send over a newer submit on the same surface", async () => {
    const user = userEvent.setup();
    const rejectors: Array<(error: Error) => void> = [];
    const sendPromises: Array<Promise<void>> = [];
    const onSend = vi.fn(() => {
      const promise = new Promise<void>((_resolve, reject) => {
        rejectors.push(reject);
      });
      sendPromises.push(promise);
      return promise;
    });
    useComposerInputStore.getState().reset();
    useDraftSessionsStore.getState().clear();
    const draftId = useDraftSessionsStore.getState().ensureEmptyDraft({
      projectId: "project-1",
      taskId: null,
    });
    useWorkspaceSelectionStore
      .getState()
      .selectDraft(draftId, null, "project-1");

    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "first{Enter}");
    expect(onSend).toHaveBeenCalledTimes(1);

    await user.type(textarea, "second{Enter}");
    expect(onSend).toHaveBeenCalledTimes(2);
    expect(composerText(textarea)).toBe("");

    // First send abandons after the second submit already cleared the composer.
    await act(async () => {
      rejectors[0]!(new DraftSendAbandonedError());
      await sendPromises[0]!.then(
        () => undefined,
        () => undefined,
      );
      await Promise.resolve();
    });
    expect(composerText(textarea)).toBe("");

    // Second send still owns the surface and can restore its own text.
    await act(async () => {
      rejectors[1]!(new Error("session start failed"));
      await sendPromises[1]!.then(
        () => undefined,
        () => undefined,
      );
      await Promise.resolve();
    });
    expect(composerText(textarea)).toBe("second");
  });

  it("does not paint a hard-fail restore onto an unrelated conversation", async () => {
    const user = userEvent.setup();
    let rejectSend!: (error: Error) => void;
    let sendPromise!: Promise<void>;
    const onSend = vi.fn(() => {
      sendPromise = new Promise<void>((_resolve, reject) => {
        rejectSend = reject;
      });
      return sendPromise;
    });
    useComposerInputStore.getState().reset();
    useDraftSessionsStore.getState().clear();
    const draftId = useDraftSessionsStore.getState().ensureEmptyDraft({
      projectId: "project-1",
      taskId: null,
    });
    useWorkspaceSelectionStore
      .getState()
      .selectDraft(draftId, null, "project-1");

    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);
    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "lost elsewhere{Enter}");
    expect(onSend).toHaveBeenCalledOnce();

    // First-send adopted the session it created, then the user opened a third chat.
    await act(() => {
      useWorkspaceSelectionStore
        .getState()
        .selectSession("session-other", "task-1", "project-1");
    });
    await flushComposerEffects();
    await waitFor(() => expect(composerText(textarea)).toBe(""));

    await act(async () => {
      const error = new Error("attach failed");
      noteFailedSendSession(error, "adopted-session");
      rejectSend(error);
      await sendPromise.then(
        () => undefined,
        () => undefined,
      );
      await Promise.resolve();
    });
    expect(composerText(textarea)).toBe("");
    expect(
      useComposerInputStore.getState().byKey["session-other"],
    ).toBeUndefined();
  });

  it.each(["", "new draft"])(
    "restores a failed adopted send without overwriting %s",
    async (next) => {
      const user = userEvent.setup();
      let rejectSend!: (error: Error) => void;
      let sendPromise!: Promise<void>;
      const onSend = vi.fn(() => {
        sendPromise = new Promise<void>((_resolve, reject) => {
          rejectSend = reject;
        });
        return sendPromise;
      });
      useComposerInputStore.getState().reset();
      useDraftSessionsStore.getState().clear();
      const draftId = useDraftSessionsStore.getState().ensureEmptyDraft({
        projectId: "project-1",
        taskId: null,
      });
      useWorkspaceSelectionStore
        .getState()
        .selectDraft(draftId, null, "project-1");

      renderWithI18n(<Composer onSend={onSend} isResponding={false} />);
      const textarea = screen.getByRole("textbox");
      await user.type(textarea, "keep on session{Enter}");

      await act(() => {
        useWorkspaceSelectionStore
          .getState()
          .selectSession("adopted-session", "task-1", "project-1");
      });
      await flushComposerEffects();
      await waitFor(() => expect(composerText(textarea)).toBe(""));

      if (next) await user.type(textarea, next);
      await act(async () => {
        const error = new Error("attach failed");
        noteFailedSendSession(error, "adopted-session");
        rejectSend(error);
        await sendPromise.then(
          () => undefined,
          () => undefined,
        );
        await Promise.resolve();
      });
      expect(composerText(textarea)).toBe(next || "keep on session");
    },
  );

  it("mentions a workspace file with @ and inserts a path chip", async () => {
    const user = userEvent.setup();
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    clientHandlers.searchWorkspace = async ({ query }) => {
      const paths = ["src/app.ts", "src/lib/util.ts", "README.md"].filter(
        (path) => path.toLowerCase().includes(query.toLowerCase()),
      );
      return {
        results: paths.map((path) => ({ kind: "file" as const, path })),
        truncated: false,
      };
    };
    clientHandlers.listWorkspaceDirectory = async () => ({
      path: "",
      entries: [
        {
          name: "README.md",
          path: "README.md",
          kind: "file",
          isSymbolicLink: false,
        },
      ],
    });

    const queryClient = createTestQueryClient();
    const chatStore = createChatStore(client.session);
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(
          ContractsClientContext.Provider,
          { value: client },
          createElement(
            ChatStoreContext.Provider,
            { value: chatStore },
            createElement(AppI18nProvider, null, children),
          ),
        ),
      );
    render(<Composer taskId="task-1" onSend={vi.fn()} isResponding={false} />, {
      wrapper,
    });

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "@app");
    expect(
      await screen.findByRole("listbox", { name: "快捷操作" }),
    ).toBeVisible();
    expect(
      await screen.findByRole("option", { name: /app\.ts/ }),
    ).toBeVisible();
    expect(screen.queryByText("Plugins")).toBeNull();

    await user.click(screen.getByRole("option", { name: /app\.ts/ }));

    expect(composerText(textarea)).toContain("`src/app.ts`");
    expect(
      textarea.querySelector("[data-composer-file='src/app.ts']"),
    ).not.toBeNull();
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
  });

  it("keeps plugins on the plus menu after @ became file mentions", async () => {
    const user = userEvent.setup();
    renderWithI18n(<Composer onSend={vi.fn()} isResponding={false} />);

    await user.type(screen.getByRole("textbox"), "@");
    expect(
      await screen.findByRole("listbox", { name: "快捷操作" }),
    ).toBeVisible();
    expect(screen.queryByText("Plugins")).toBeNull();
    expect(
      screen.getByText(
        /选择项目后即可用 @ 引用文件或文件夹|Select a project to mention files or folders/,
      ),
    ).toBeVisible();

    await user.keyboard("{Escape}");
    await user.click(screen.getByRole("button", { name: "打开快捷操作" }));
    expect(screen.getByRole("option", { name: "添加图片" })).toBeVisible();
  });

  it("mentions a project file with @ when no task is selected yet", async () => {
    const user = userEvent.setup();
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    clientHandlers.listProjectDirectory = async () => ({
      path: "",
      entries: [
        {
          name: "README.md",
          path: "README.md",
          kind: "file",
          isSymbolicLink: false,
        },
      ],
    });
    clientHandlers.searchProject = async ({ query }) => ({
      results: ["src/draft.ts"]
        .filter((path) => path.toLowerCase().includes(query.toLowerCase()))
        .map((path) => ({ kind: "file" as const, path })),
      truncated: false,
    });

    const queryClient = createTestQueryClient();
    const chatStore = createChatStore(client.session);
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(
          ContractsClientContext.Provider,
          { value: client },
          createElement(
            ChatStoreContext.Provider,
            { value: chatStore },
            createElement(AppI18nProvider, null, children),
          ),
        ),
      );
    render(
      <Composer projectId="project-1" onSend={vi.fn()} isResponding={false} />,
      { wrapper },
    );

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "@draft");
    await user.click(await screen.findByRole("option", { name: /draft\.ts/ }));

    expect(composerText(textarea)).toContain("`src/draft.ts`");
    expect(
      textarea.querySelector("[data-composer-file='src/draft.ts']"),
    ).not.toBeNull();
  });

  it("mentions a workspace folder with @ and inserts a path chip", async () => {
    const user = userEvent.setup();
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    clientHandlers.listWorkspaceDirectory = async () => ({
      path: "",
      entries: [
        {
          name: "src",
          path: "src",
          kind: "directory",
          isSymbolicLink: false,
        },
        {
          name: "README.md",
          path: "README.md",
          kind: "file",
          isSymbolicLink: false,
        },
      ],
    });
    clientHandlers.searchWorkspace = async ({ query }) => ({
      results: ["src/app.ts"]
        .filter((path) => path.toLowerCase().includes(query.toLowerCase()))
        .map((path) => ({ kind: "file" as const, path })),
      truncated: false,
    });

    const queryClient = createTestQueryClient();
    const chatStore = createChatStore(client.session);
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(
          ContractsClientContext.Provider,
          { value: client },
          createElement(
            ChatStoreContext.Provider,
            { value: chatStore },
            createElement(AppI18nProvider, null, children),
          ),
        ),
      );
    render(<Composer taskId="task-1" onSend={vi.fn()} isResponding={false} />, {
      wrapper,
    });

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "@");
    const folderOption = await screen.findByRole("option", { name: /^src/ });
    expect(folderOption).toBeVisible();
    await user.click(folderOption);

    expect(composerText(textarea)).toContain("`src`");
    expect(textarea.querySelector("[data-composer-file='src']")).not.toBeNull();
  });

  it("keeps root file hits during debounce but disables selection until search settles", async () => {
    const user = userEvent.setup();
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    clientHandlers.listWorkspaceDirectory = async () => ({
      path: "",
      entries: [
        {
          name: "README.md",
          path: "README.md",
          kind: "file",
          isSymbolicLink: false,
        },
      ],
    });
    let releaseSearch: (value: {
      results: Array<{ kind: "file"; path: string }>;
      truncated: boolean;
    }) => void = () => {};
    clientHandlers.searchWorkspace = () =>
      new Promise((resolve) => {
        releaseSearch = resolve;
      });

    const queryClient = createTestQueryClient();
    const chatStore = createChatStore(client.session);
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(
          ContractsClientContext.Provider,
          { value: client },
          createElement(
            ChatStoreContext.Provider,
            { value: chatStore },
            createElement(AppI18nProvider, null, children),
          ),
        ),
      );
    render(<Composer taskId="task-1" onSend={vi.fn()} isResponding={false} />, {
      wrapper,
    });

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "@");
    const rootOption = await screen.findByRole("option", {
      name: /README\.md/,
    });
    expect(rootOption).toBeVisible();
    expect(rootOption).toBeEnabled();

    await user.type(textarea, "app");
    expect(
      await screen.findByRole("option", { name: /README\.md/ }),
    ).toHaveAttribute("aria-disabled", "true");
    expect(screen.queryByText(/正在搜索文件|Searching files/)).toBeNull();

    await act(async () => {
      await new Promise((resolve) =>
        setTimeout(resolve, FILE_MENTION_DEBOUNCE_MS + 40),
      );
    });
    // Fetch keeps prior hits visible (locked) with searching chrome above.
    expect(screen.getByRole("option", { name: /README\.md/ })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    expect(screen.getByText(/正在搜索文件|Searching files/)).toBeVisible();

    await act(async () => {
      releaseSearch({
        results: [{ kind: "file", path: "src/app.ts" }],
        truncated: false,
      });
    });
    const appOption = await screen.findByRole("option", { name: /app\.ts/ });
    expect(appOption).toHaveAttribute("aria-disabled", "false");
  });

  it("shows an error when workspace file search fails", async () => {
    const user = userEvent.setup();
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    clientHandlers.searchWorkspace = async () => {
      throw new Error("search failed");
    };

    const queryClient = createTestQueryClient();
    const chatStore = createChatStore(client.session);
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(
          ContractsClientContext.Provider,
          { value: client },
          createElement(
            ChatStoreContext.Provider,
            { value: chatStore },
            createElement(AppI18nProvider, null, children),
          ),
        ),
      );
    render(<Composer taskId="task-1" onSend={vi.fn()} isResponding={false} />, {
      wrapper,
    });

    await user.type(screen.getByRole("textbox"), "@app");
    expect(
      await screen.findByText(
        /无法搜索工作区文件|Could not search workspace files/,
      ),
    ).toBeVisible();
    expect(screen.queryByRole("option")).toBeNull();
  });

  it("keeps typing after an @ file chip inserted mid-prompt", async () => {
    const user = userEvent.setup();
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    clientHandlers.searchWorkspace = async () => ({
      results: [{ kind: "file", path: "src/mid.ts" }],
      truncated: false,
    });

    const queryClient = createTestQueryClient();
    const chatStore = createChatStore(client.session);
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(
          ContractsClientContext.Provider,
          { value: client },
          createElement(
            ChatStoreContext.Provider,
            { value: chatStore },
            createElement(AppI18nProvider, null, children),
          ),
        ),
      );
    render(<Composer taskId="task-1" onSend={vi.fn()} isResponding={false} />, {
      wrapper,
    });

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "check @mid");
    await user.click(await screen.findByRole("option", { name: /mid\.ts/ }));
    await user.keyboard("please");

    // Chip serialization already inserts a trailing space after the atom.
    expect(composerText(textarea)).toBe("check `src/mid.ts` please");
  });
});

describe("Composer send gating", () => {
  const SEND_HINT = /请先选择一个可用的Agent模型|Pick an available agent/;
  const sendButton = () =>
    screen.getByRole("button", { name: /发送消息|Send message/ });

  it("keeps typing and attachments available while the send button is gated", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    renderWithI18n(
      <TooltipProvider>
        <Composer
          onSend={onSend}
          isResponding={false}
          sendDisabledHint="hint"
        />
      </TooltipProvider>,
    );

    // Dimmed via aria-disabled rather than disabled, so the control stays in
    // the tab order and keyboard users can reach the explanation.
    expect(sendButton()).toHaveAttribute("aria-disabled", "true");
    expect(sendButton()).toBeEnabled();
    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "hello");

    expect(composerText(textarea)).toBe("hello");
    // The gated control is focusable, so a direct click reaches submit and has
    // to be absorbed by the canSend guard rather than by the disabled state.
    await user.click(sendButton());
    expect(onSend).not.toHaveBeenCalled();
  });

  it("does not send on Enter while gated and parks the typed text", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    renderWithI18n(
      <TooltipProvider>
        <Composer
          onSend={onSend}
          isResponding={false}
          sendDisabledHint="hint"
        />
      </TooltipProvider>,
    );

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "hello{Enter}");

    expect(onSend).not.toHaveBeenCalled();
    expect(composerText(textarea)).toBe("hello");
  });

  it("explains the gate on hover over the gated send button", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    renderWithI18n(
      <TooltipProvider>
        <Composer
          onSend={onSend}
          isResponding={false}
          sendDisabledHint="请先选择一个可用的Agent模型"
        />
      </TooltipProvider>,
    );

    await user.hover(sendButton());
    expect(await screen.findByText(SEND_HINT)).toBeVisible();
  });

  it("explains the gate on keyboard focus of the gated send button", async () => {
    const onSend = vi.fn();
    renderWithI18n(
      <TooltipProvider>
        <Composer
          onSend={onSend}
          isResponding={false}
          sendDisabledHint="请先选择一个可用的Agent模型"
        />
      </TooltipProvider>,
    );

    // Hover is unavailable to a keyboard-only user; tabbing to the dimmed
    // button is what surfaces the hint there. The gated control keeps its tab
    // stop precisely so this path exists.
    act(() => sendButton().focus());
    expect(await screen.findByText(SEND_HINT)).toBeVisible();
  });

  it("pins the hint open when a gated Enter refuses to send, then fades it", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    renderWithI18n(
      <TooltipProvider>
        <Composer
          onSend={onSend}
          isResponding={false}
          sendDisabledHint="请先选择一个可用的Agent模型"
        />
      </TooltipProvider>,
    );

    await user.type(screen.getByRole("textbox"), "hello{Enter}");

    expect(onSend).not.toHaveBeenCalled();
    // The refusal is announced at the button, not swallowed silently — the
    // keyboard send gets the same feedback a hover on the button would give.
    expect(await screen.findByText(SEND_HINT)).toBeVisible();
    // The pin is transient: the bubble retires itself after the pin window.
    await waitFor(() => expect(screen.queryByText(SEND_HINT)).toBeNull(), {
      timeout: 4_000,
    });
  });

  it("retires a pinned hint the moment the gate lifts", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const view = renderWithI18n(
      <TooltipProvider>
        <Composer
          onSend={onSend}
          isResponding={false}
          sendDisabledHint="请先选择一个可用的Agent模型"
        />
      </TooltipProvider>,
    );

    await user.type(screen.getByRole("textbox"), "hello{Enter}");
    expect(await screen.findByText(SEND_HINT)).toBeVisible();

    // A stale hint must never linger over a send button that works again, so
    // the pin dies with the gate instead of outliving it to the pin timeout.
    view.rerender(
      <TooltipProvider>
        <Composer onSend={onSend} isResponding={false} />
      </TooltipProvider>,
    );
    await waitFor(() => expect(screen.queryByText(SEND_HINT)).toBeNull());
  });

  it("never attaches the hint to the stop control of a live turn", async () => {
    const user = userEvent.setup();
    const onStop = vi.fn();
    renderWithI18n(
      <TooltipProvider>
        <Composer
          onSend={vi.fn()}
          isResponding
          onStop={onStop}
          sendDisabledHint="hint"
        />
      </TooltipProvider>,
    );

    const stopButton = screen.getByRole("button", {
      name: /正在启动|Starting/,
    });
    expect(stopButton).toBeEnabled();
    await user.hover(stopButton);
    expect(screen.queryByText(SEND_HINT)).toBeNull();

    await user.click(stopButton);
    expect(onStop).toHaveBeenCalledOnce();
  });

  it("lifts the gate on rerender so a later send is not blocked", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const view = renderWithI18n(
      <TooltipProvider>
        <Composer
          onSend={onSend}
          isResponding={false}
          sendDisabledHint="hint"
        />
      </TooltipProvider>,
    );

    const textarea = screen.getByRole("textbox");
    await user.type(textarea, "hello");
    expect(sendButton()).toHaveAttribute("aria-disabled", "true");

    view.rerender(
      <TooltipProvider>
        <Composer onSend={onSend} isResponding={false} />
      </TooltipProvider>,
    );
    expect(sendButton()).toBeEnabled();
    await user.type(textarea, "{Enter}");
    expect(onSend).toHaveBeenCalledWith("hello");
  });

  it("does not send an empty composer on Enter now that submit checks canSend", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    renderWithI18n(<Composer onSend={onSend} isResponding={false} />);

    await user.type(screen.getByRole("textbox"), "{Enter}");

    expect(onSend).not.toHaveBeenCalled();
  });
});

describe("Structured ACP content", () => {
  it("renders structured resources and previews images with wheel zoom", async () => {
    const user = userEvent.setup();
    const image = {
      type: "image" as const,
      data: "aGVsbG8=",
      mimeType: "image/png",
      uri: "file:///preview.png",
    };
    const items: ChatContent[] = [
      {
        kind: "content",
        id: "audio",
        source: "message",
        content: { type: "audio", data: "aGVsbG8=", mimeType: "audio/mpeg" },
        createdAt: 2,
      },
      {
        kind: "content",
        id: "link",
        source: "message",
        content: {
          type: "resource_link",
          name: "docs",
          title: "ACP docs",
          description: "Protocol reference",
          uri: "https://example.com/acp",
          size: 2048,
        },
        createdAt: 3,
      },
      {
        kind: "content",
        id: "resource",
        source: "message",
        content: {
          type: "resource",
          resource: {
            uri: "file:///notes.txt",
            mimeType: "text/plain",
            text: "embedded notes",
          },
        },
        createdAt: 4,
      },
    ];
    const mediaTurn = turn("media", "show files", 1, items);
    mediaTurn.userMessage.structuredContent = [image];
    const view = renderWithI18n(
      <MessageList turns={[mediaTurn]} userName="Eric" isResponding={false} />,
    );

    const inlineImage = screen.getByRole("img", { name: "preview.png" });
    expect(inlineImage).toHaveAttribute("loading", "lazy");
    expect(inlineImage.closest("a")).toBeNull();
    expect(inlineImage.closest("button")).toBeNull();
    const expandButton = screen.getByRole("button", {
      name: "展开图片 preview.png",
    });
    expect(expandButton).toHaveClass("cursor-pointer");
    expect(view.container.querySelector("audio[controls]")).toHaveAttribute(
      "src",
      "data:audio/mpeg;base64,aGVsbG8=",
    );
    expect(screen.getByRole("link", { name: /ACP docs/ })).toHaveAttribute(
      "href",
      "https://example.com/acp",
    );
    expect(screen.getByText("embedded notes")).toBeVisible();

    await user.click(expandButton);
    expect(screen.getByRole("dialog")).toHaveStyle({
      width: "calc(100vw - 3rem)",
      maxWidth: "88rem",
      height: "calc(100dvh - 3rem)",
    });
    const canvas = screen.getByLabelText("preview.png，缩放 100%");
    const previewImage = document.querySelector('[data-slot="preview-image"]');
    expect(previewImage).not.toBeNull();
    canvas.scrollLeft = 12;
    canvas.scrollTop = 18;
    const wheel = new WheelEvent("wheel", {
      deltaY: -100,
      bubbles: true,
      cancelable: true,
    });
    act(() => expect(canvas.dispatchEvent(wheel)).toBe(false));
    expect(screen.getByLabelText("preview.png，缩放 110%")).toBeVisible();
    expect(previewImage).toHaveStyle({
      transform: "translate(-50%, -50%) translate(0px, 0px) scale(1.1)",
    });
    expect(canvas).toHaveProperty("scrollLeft", 12);
    expect(canvas).toHaveProperty("scrollTop", 18);
    canvas.scrollLeft = 0;
    canvas.scrollTop = 0;
    fireEvent.pointerDown(canvas, {
      button: 0,
      pointerId: 7,
      clientX: 100,
      clientY: 100,
    });
    expect(canvas).toHaveClass("cursor-grabbing");
    fireEvent.pointerMove(canvas, { pointerId: 7, clientX: 60, clientY: 70 });
    expect(previewImage).toHaveStyle({
      transform: "translate(-50%, -50%) translate(-40px, -30px) scale(1.1)",
    });
    fireEvent.pointerUp(canvas, { pointerId: 7, clientX: 60, clientY: 70 });
    expect(canvas).toHaveClass("cursor-grab");
    expect(screen.getByRole("button", { name: "关闭图片预览" })).toBeVisible();
  });
});

describe("ChatView", () => {
  it.each([true, false])(
    "exposes full managed command and path, never a remembered permission (once=%s)",
    async (once) => {
      const user = userEvent.setup();
      const answer = vi.fn();
      const command = "build --input " + "deep/".repeat(80) + "source.txt";
      const path = "folder/".repeat(90) + "destination.txt";
      renderWithI18n(
        <ChatView
          managed
          managedTitle="Alpha"
          sessionId="version-2"
          turns={[]}
          userName="Eric"
          isResponding
          onStop={vi.fn()}
          error={null}
          onSend={vi.fn()}
          onRespondToPermission={answer}
          pendingPermissions={[
            {
              permissionRequestId: "opaque",
              toolCall: {
                toolCallId: "t",
                title: "Edit",
                rawInput: { command, path },
              },
              options: [
                {
                  optionId: "forever",
                  kind: "allow_always",
                  name: "Never expose this",
                },
                ...(once
                  ? [
                      {
                        optionId: "one",
                        kind: "allow_once" as const,
                        name: "Once",
                      },
                    ]
                  : []),
              ],
            },
          ]}
        />,
      );
      expect(
        screen.getByRole("button", { name: /停止|Stop generating/ }),
      ).toBeEnabled();
      expect(screen.getByText(/Alpha .*version-2/)).toBeInTheDocument();
      await user.click(screen.getByText(/完整操作范围|Full operation details/));
      const details = document.querySelector("details[open] pre");
      expect(details?.textContent).toContain(command);
      expect(details?.textContent).toContain(path);
      expect(screen.queryByText("Never expose this")).toBeNull();
      const allow = screen.queryByRole("button", {
        name: /仅允许这次|Allow once/,
      });
      if (once) {
        expect(allow).toBeInTheDocument();
        await user.click(allow!);
      } else {
        expect(allow).toBeNull();
        await user.click(screen.getByRole("button", { name: /拒绝|Deny/ }));
      }
      expect(answer).toHaveBeenCalledWith("opaque", once ? "one" : "");
    },
  );

  it("shows loaded node replies immediately and keeps ordinary chat's entrance", () => {
    const props = {
      turns: [
        turn("t1", "prompt", 1, [assistantItem("a1", "Loaded reply", 2)]),
      ],
      userName: "Eric",
      isResponding: false,
      error: null,
      onSend: vi.fn(),
    };
    const view = renderWithI18n(
      <ChatView
        {...props}
        hideInitialUserMessage
        conversationNavigation={{ placement: "container" }}
      />,
    );
    const list = screen.getByTestId("message-list");
    expect(list).toHaveTextContent("Loaded reply");
    expect(list).not.toHaveClass("fade-in");
    view.rerender(<ChatView {...props} />);
    expect(screen.getByTestId("message-list")).toHaveClass(
      "animate-in",
      "fade-in",
    );
  });

  it("fits a multiline node editor beside a wrapping step bar and resets for ordinary chat", async () => {
    const callbacks = new Map<Element, () => void>();
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(private readonly notify: ResizeObserverCallback) {}
        observe(target: Element) {
          callbacks.set(target, () => this.notify([], this));
        }
        unobserve() {}
        disconnect() {}
      },
    );
    const props = {
      turns: [turn("t1", "working", 1)],
      userName: "Eric",
      isResponding: false,
      error: null,
      onSend: vi.fn(),
    };
    const view = renderWithI18n(
      <ChatView
        {...props}
        conversationNavigation={{ placement: "container" }}
      />,
    );
    const pane = screen.getByRole("main");
    const editor = pane.querySelector<HTMLElement>(
      '[data-slot="composer-editor"] .tiptap',
    )!;
    const slot = Array.from(pane.children).find((el) =>
      el.contains(editor),
    ) as HTMLElement;
    const paneHeight = vi.spyOn(pane, "clientHeight", "get");
    const slotRect = vi.spyOn(slot, "getBoundingClientRect");
    const editorRect = vi.spyOn(editor, "getBoundingClientRect");
    const layout = (panePx: number, slotPx: number, editorPx: number) => {
      paneHeight.mockReturnValue(panePx);
      slotRect.mockReturnValue(new DOMRect(0, 0, 300, slotPx));
      editorRect.mockReturnValue(new DOMRect(0, 0, 266, editorPx));
    };
    const resize = async (target: Element) => {
      const previous = slot.style.getPropertyValue("--node-editor-limit");
      await act(async () => {
        callbacks.get(target)!();
        expect(slot.style.getPropertyValue("--node-editor-limit")).toBe(
          previous,
        );
        await new Promise<void>((resolve) =>
          requestAnimationFrame(() => resolve()),
        );
      });
    };
    layout(360, 352, 200);
    await resize(pane);
    expect(slot.style.getPropertyValue("--node-editor-limit")).toBe("96px");
    layout(360, 280, 96);
    await resize(slot);
    expect(slot.style.getPropertyValue("--node-editor-limit")).toBe("64px");
    // A five-line draft crosses the slot's rounding boundary when capped.
    layout(486, 373.53125, 137.28125);
    await resize(pane);
    expect(slot.style.getPropertyValue("--node-editor-limit")).toBe("137px");
    layout(486, 373.25, 137);
    await resize(slot);
    expect(slot.style.getPropertyValue("--node-editor-limit")).toBe("137px");
    // A full checklist plus rejection notes can exceed even the minimum.
    layout(335, 466, 32);
    let scrollbarWidthDuringMeasure: string | undefined;
    slotRect.mockImplementationOnce(() => {
      scrollbarWidthDuringMeasure = pane.style.scrollbarWidth;
      return new DOMRect(0, 0, 300, 466);
    });
    await resize(slot);
    expect(scrollbarWidthDuringMeasure).toBe("none");
    expect(slot.style.getPropertyValue("--node-editor-limit")).toBe("32px");
    expect(pane).toHaveClass("overflow-y-auto");
    expect(pane).not.toHaveClass("scrollbar-hide");
    expect(pane.style.scrollbarWidth).not.toBe("none");
    layout(335, 373.25, 137);
    await resize(pane);
    expect(slot.style.getPropertyValue("--node-editor-limit")).toBe("32px");
    layout(600, 268.25, 32);
    await resize(pane);
    expect(slot.style.getPropertyValue("--node-editor-limit")).toBe("200px");
    view.rerender(<ChatView {...props} />);
    expect(slot.style.getPropertyValue("--node-editor-limit")).toBe("");
  });
  it("shows session setup separately before starting the response timer", () => {
    const liveTurn = turn("turn-1", "hello", Date.now(), [], "streaming");
    const view = renderWithI18n(
      <ChatView
        turns={[liveTurn]}
        userName="Eric"
        isResponding
        sessionSetups={[
          {
            id: "setup-1",
            turnIndex: 0,
            status: "connecting",
            startedAt: Date.now(),
          },
        ]}
        error={null}
        onSend={() => {}}
      />,
    );

    expect(
      screen.getByRole("status", {
        name: /正在建立 Agent 会话|Establishing Agent session/,
      }),
    ).not.toHaveTextContent(formatClock(liveTurn.createdAt));
    expect(
      screen.queryByRole("status", {
        name: /助手正在运行|Assistant is working/,
      }),
    ).toBeNull();

    liveTurn.responseStartedAt = 3_000;
    view.rerender(
      <ChatView
        turns={[liveTurn]}
        userName="Eric"
        isResponding
        sessionSetups={[
          {
            id: "setup-1",
            turnIndex: 0,
            status: "connected",
            startedAt: 1_000,
            durationMs: 2_000,
          },
        ]}
        error={null}
        onSend={() => {}}
      />,
    );

    expect(
      screen.getByRole("status", {
        name: /Agent 会话已建立|Agent session established/,
      }),
    ).toHaveTextContent(
      `${formatClock(3_000)} · ${appI18n.t("chat.sessionSetup.connected")} · ${appI18n.t("chat.totalTime")} 2s`,
    );
    expect(
      screen.getByRole("status", { name: /助手正在运行|Assistant is working/ }),
    ).toBeInTheDocument();
  });

  it("keeps ordinary chat spacing outside the embedded node session", () => {
    renderWithI18n(
      <ChatView
        turns={[turn("t1", "hello", 1)]}
        userName="Eric"
        isResponding={false}
        error={null}
        onSend={() => {}}
      />,
    );
    const list = screen.getByTestId("message-list");
    expect(list.firstElementChild).toHaveClass("pt-5", "pb-6", "sm:pt-8");
    expect(list.firstElementChild).not.toHaveClass("pb-1");
  });

  it("disables composition and shows the unavailable Agent session error", () => {
    renderWithI18n(
      <ChatView
        turns={[]}
        userName="Eric"
        isResponding={false}
        error="Agent session unavailable"
        disabled
        onSend={() => {}}
      />,
    );

    expect(screen.getByRole("alert")).toHaveTextContent(
      "Agent session unavailable",
    );
    expect(screen.getByRole("textbox")).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    expect(screen.getByRole("textbox")).toHaveAttribute(
      "contenteditable",
      "false",
    );
    expect(screen.getAllByRole("button")).toEqual(
      expect.arrayContaining([expect.objectContaining({ disabled: true })]),
    );
  });

  it("suppresses the OS context menu across the conversation area", () => {
    renderWithI18n(
      <ChatView
        turns={[]}
        userName="Eric"
        isResponding={false}
        error={null}
        onSend={() => {}}
      />,
    );

    const pane = screen.getByRole("main");
    const event = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
    });
    fireEvent(pane, event);
    expect(event.defaultPrevented).toBe(true);
  });

  it("copies a selected transcript through the conversation context menu", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText, readText: vi.fn() },
    });
    renderWithI18n(
      <ChatView
        turns={[turn("t1", "hello from the user", 1)]}
        userName="Eric"
        isResponding={false}
        error={null}
        onSend={() => {}}
      />,
    );

    const thread = screen.getByTestId("message-list");
    fireEvent.contextMenu(thread);
    await user.click(await screen.findByRole("menuitem", { name: "全选" }));
    // Finish closing the first popup before reopening it; otherwise its pending
    // focus restoration can race the next menu interaction on slower CI workers.
    await waitFor(() =>
      expect(screen.queryByRole("menu")).not.toBeInTheDocument(),
    );
    // Select All re-applies after menu close; wait for that frame on slow workers.
    await waitFor(() =>
      expect(window.getSelection()?.toString()).toContain(
        "hello from the user",
      ),
    );
    fireEvent.contextMenu(thread);
    const copy = await screen.findByRole("menuitem", { name: "复制" });
    expect(copy).not.toHaveAttribute("aria-disabled", "true");
    await user.click(copy);

    await waitFor(() => expect(writeText).toHaveBeenCalled());
    expect(String(writeText.mock.calls[0]?.[0] ?? "")).toMatch(
      /hello from the user/,
    );
  });

  it("keeps the disabled hint shut when the pointer never left the enabled composer", async () => {
    const user = userEvent.setup();
    const view = renderWithI18n(
      <ChatView
        turns={[]}
        userName="Eric"
        isResponding={false}
        error={null}
        onSend={() => {}}
      />,
    );

    // Hover the composer while it has no hint. The real app then slides the
    // composer out from under the pointer, so no pointerleave ever arrives.
    await user.hover(screen.getByRole("textbox"));

    view.rerender(
      <ChatView
        turns={[]}
        userName="Eric"
        isResponding={false}
        error={null}
        disabled
        disabledHint="pick a project"
        onSend={() => {}}
      />,
    );

    expect(screen.queryByText("pick a project")).toBeNull();
  });

  it("treats an omitted catalog as not reported", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <ChatView
        turns={[]}
        userName="Eric"
        isResponding={false}
        error={null}
        onSend={() => {}}
      />,
    );
    const textarea = screen.getByRole("textbox");

    await user.type(textarea, "/mcp");

    expect(
      await screen.findByText(
        "执行一轮对话后，Agent 自带命令和 skill 才会显示",
      ),
    ).toBeVisible();
    expect(textarea.querySelector(".composer-unsupported-command")).toBeNull();
  });

  it("renders execution context immediately above the composer surface", () => {
    renderWithI18n(
      <ChatView
        turns={[]}
        userName="Eric"
        isResponding={false}
        error={null}
        contextBar={<span>Ora / frontend</span>}
        onSend={() => {}}
      />,
    );

    const composer = screen
      .getByRole("textbox")
      .closest('[data-slot="composer"]');
    const context = screen
      .getByText("Ora / frontend")
      .closest('[data-slot="composer-context"]');
    expect(composer).not.toBeNull();
    expect(context).not.toBeNull();
    expect(composer?.contains(context)).toBe(false);
    expect(
      context?.nextElementSibling?.querySelector('[data-slot="composer"]'),
    ).toBe(composer);
  });

  it("shows the history loading indicator without the landing copy while a session loads", () => {
    renderWithI18n(
      <ChatView
        turns={[]}
        userName="Eric"
        isResponding={false}
        isLoading
        error={null}
        onSend={() => {}}
      />,
    );

    // Thread layout: the loading status stands in for the yet-to-arrive turns and
    // the landing heading/suggestions are gone, so the composer has slid down.
    expect(
      screen.getByRole("status", { name: /加载历史|Loading history/ }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("heading")).toBeNull();
    expect(screen.queryByRole("textbox")).toBeInTheDocument();
  });

  it("slides the composer down once when a session is selected, not again when its turns land", () => {
    // Same FLIP harness as below: jsdom lacks layout and the Web Animations API.
    let top = 300;
    const rectSpy = vi
      .spyOn(Element.prototype, "getBoundingClientRect")
      .mockImplementation(() => ({ top }) as DOMRect);
    const animate = vi.fn();
    Object.defineProperty(Element.prototype, "animate", {
      configurable: true,
      writable: true,
      value: animate,
    });

    // Landing state: nothing selected, composer centered.
    const view = renderWithI18n(
      <ChatView
        turns={[]}
        userName="Eric"
        isResponding={false}
        error={null}
        onSend={() => {}}
      />,
    );

    // Selecting a session flips it into the loading thread layout: the composer
    // slides down here, before any turn exists.
    top = 800;
    view.rerender(
      <ChatView
        turns={[]}
        userName="Eric"
        isResponding={false}
        isLoading
        error={null}
        onSend={() => {}}
      />,
    );
    expect(animate).toHaveBeenCalledTimes(1);

    // History arriving is not a landing→thread transition, so it must not replay
    // the slide — otherwise the composer animates twice for one selection.
    view.rerender(
      <ChatView
        turns={[turn("turn-1", "hello", 100)]}
        userName="Eric"
        isResponding={false}
        error={null}
        onSend={() => {}}
      />,
    );
    expect(animate).toHaveBeenCalledTimes(1);

    rectSpy.mockRestore();
    Reflect.deleteProperty(Element.prototype, "animate");
  });

  it("slides the same composer node down when the first message arrives", () => {
    // jsdom has no layout and no Web Animations API, so both are stood up here:
    // the rects drive the FLIP delta and the spy captures the resulting keyframes.
    let top = 300;
    const rectSpy = vi
      .spyOn(Element.prototype, "getBoundingClientRect")
      .mockImplementation(() => ({ top }) as DOMRect);
    const animate = vi.fn();
    Object.defineProperty(Element.prototype, "animate", {
      configurable: true,
      writable: true,
      value: animate,
    });

    const view = renderWithI18n(
      <ChatView
        turns={[]}
        userName="Eric"
        isResponding={false}
        error={null}
        onSend={() => {}}
      />,
    );
    const landingComposer = screen.getByRole("textbox");

    top = 800;
    view.rerender(
      <ChatView
        turns={[turn("turn-1", "hello", 100)]}
        userName="Eric"
        isResponding={false}
        error={null}
        onSend={() => {}}
      />,
    );

    // Identity is the whole point: a remounted composer cannot be animated and
    // would drop whatever the user had typed.
    expect(screen.getByRole("textbox")).toBe(landingComposer);
    expect(animate).toHaveBeenCalledWith(
      [{ transform: "translateY(-500px)" }, { transform: "translateY(0)" }],
      expect.objectContaining({ duration: expect.any(Number) }),
    );

    rectSpy.mockRestore();
    Reflect.deleteProperty(Element.prototype, "animate");
  });
});

describe("MessageList", () => {
  it("shows assistant clock time only after completion and uses the completion time", () => {
    const startedAt = new Date(2026, 0, 1, 10, 0).getTime();
    const firstChunkAt = startedAt + 60_000;
    const completedAt = startedAt + 180_000;
    const liveTurn = turn(
      "live-turn",
      "go",
      startedAt,
      [assistantItem("live-answer", "working", firstChunkAt)],
      "streaming",
    );
    const view = renderWithI18n(
      <MessageList turns={[liveTurn]} userName="Eric" isResponding />,
    );

    expect(document.body).not.toHaveTextContent(formatClock(firstChunkAt));

    view.rerender(
      <MessageList
        turns={[{ ...liveTurn, status: "completed", durationMs: 180_000 }]}
        userName="Eric"
        isResponding={false}
      />,
    );

    expect(document.body).toHaveTextContent(formatClock(completedAt));
    expect(document.body).not.toHaveTextContent(formatClock(firstChunkAt));
  });

  it("shows explicit turn and tool durations and omits missing timing labels", async () => {
    const user = userEvent.setup();
    const timedTurn: ChatTurn = {
      id: "timed-turn",
      userMessage: {
        kind: "message",
        id: "user-timed",
        role: "user",
        content: "run tests",
        createdAt: 1_000,
      },
      items: [
        {
          kind: "toolCall",
          id: "timed-tool",
          title: "Tests",
          status: "completed",
          content: [],
          locations: [],
          createdAt: 2_000,
          updatedAt: 6_000,
          startedAt: 2_000,
          durationMs: 4_000,
        },
        {
          kind: "toolCall",
          id: "untimed-tool",
          title: "Legacy",
          status: "completed",
          content: [],
          locations: [],
          createdAt: 2_000,
          updatedAt: 3_000,
        },
        {
          kind: "message",
          id: "assistant-timed",
          role: "assistant",
          content: "done",
          createdAt: 7_000,
        },
      ],
      status: "completed",
      stopReason: "end_turn",
      error: null,
      createdAt: 1_000,
      durationMs: 6_000,
    };

    renderWithI18n(
      <MessageList turns={[timedTurn]} userName="Eric" isResponding={false} />,
    );
    await user.click(
      screen.getByText(appI18n.t("chat.activityPhase.title.completed")),
    );

    const renderedText = document.body.textContent ?? "";
    expect(renderedText).toContain(`${appI18n.t("chat.totalTime")} 4s`);
    expect(renderedText).toContain(`${appI18n.t("chat.totalTime")} 6s`);
    expect(
      renderedText.match(new RegExp(appI18n.t("chat.totalTime"), "g")),
    ).toHaveLength(2);
  });
  it("keeps the ordinary conversation navigator at its viewport threshold", () => {
    renderWithI18n(
      <MessageList
        turns={[
          turn("turn-1", "First", 100, [
            assistantItem("assistant-1", "First answer", 200),
          ]),
        ]}
        userName="Eric"
        isResponding={false}
      />,
    );

    expect(screen.queryByTestId("conversation-anchor-list")).toBeNull();
  });

  it("renders sent user Markdown and copies the source string", async () => {
    const user = userEvent.setup();
    const writeText = vi
      .spyOn(navigator.clipboard, "writeText")
      .mockResolvedValue();
    const source = "**bold** and [Docs](https://example.com)";
    renderWithI18n(
      <MessageList
        turns={[turn("turn-md", source, 100)]}
        userName="Eric"
        isResponding={false}
      />,
    );

    expect(screen.getByText("bold").tagName).toMatch(/^(STRONG|B)$/);
    expect(screen.getByRole("link", { name: "Docs" })).toHaveAttribute(
      "href",
      "https://example.com",
    );
    expect(screen.queryByText(/\*\*bold\*\*/)).toBeNull();

    const row = screen.getByText("bold").closest(".group\\/message");
    expect(row).not.toBeNull();
    await user.hover(row!);
    await user.click(screen.getByRole("button", { name: /复制|Copy/ }));
    expect(writeText).toHaveBeenCalledWith(source);
    writeText.mockRestore();
  });

  it("renders user composer surfaces: highlight, multiline, and headings", () => {
    const source = [
      "# Title",
      "first line",
      "second line",
      "==glow== and ~~gone~~",
    ].join("\n");
    renderWithI18n(
      <MessageList
        turns={[turn("turn-surface", source, 100)]}
        userName="Eric"
        isResponding={false}
      />,
    );

    expect(
      screen.getByRole("heading", { level: 1, name: "Title" }),
    ).not.toBeNull();
    expect(screen.getByText("first line").tagName).toBe("P");
    expect(screen.getByText("second line").tagName).toBe("P");
    expect(screen.getByText("glow").tagName).toBe("MARK");
    expect(screen.getByText("gone").tagName).toBe("DEL");
  });

  it("collapses user PDF images together and preserves the prompt", async () => {
    const media = turn(
      "pdf-prompt",
      "Summarize · PDF p.1–3/3 · JPEG p.2,3",
      100,
    );
    media.userMessage.structuredContent = [2, 3].map(() => ({
      type: "image" as const,
      mimeType: "image/jpeg",
      data: "AAAA",
    }));
    const user = userEvent.setup();
    renderWithI18n(
      <MessageList turns={[media]} userName="Eric" isResponding={false} />,
    );
    const toggle = screen.getByRole("button", {
      name: /附加图片|Attached images/,
    });
    expect(screen.queryByRole("img")).toBeNull();
    expect(screen.getByText(/Summarize/)).toBeVisible();
    await user.click(toggle);
    expect(
      screen.getAllByRole("img", { name: /附加图片|Attached image/ }),
    ).toHaveLength(2);
    await user.click(toggle);
    expect(screen.queryByRole("img")).toBeNull();
  });
  it("requires explicit approval for risky PDF image delivery and opens the selected page at full window size", async () => {
    const user = userEvent.setup();
    const images = [{ page: 2, size: 3, data: "AAAA" }];
    const pdf = preparePdf(
      {
        id: "doc",
        name: "paper.pdf",
        extension: "pdf",
        size: 50,
        mode: "mixed",
        result: selectPages(["a", "b�"]),
      },
      unknownTarget,
      images,
      0,
    );
    renderWithI18n(
      <DocumentList
        chatKey="test"
        delivery={{
          target: unknownTarget,
          pictures: images,
          documents: [pdf],
          status: undefined,
          byId: new Map([["doc", { images, omitted: [] }]]),
        }}
      />,
    );
    await user.click(
      screen.getByRole("button", { name: /展开附件|Expand attachment/ }),
    );
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    await user.click(screen.getByText(/图片预览|Preview images/));
    await user.click(
      screen.getByRole("button", { name: /paper.pdf · PDF p.2/ }),
    );
    expect(screen.getByRole("dialog")).toHaveStyle({
      width: "100vw",
      height: "100dvh",
    });
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });
  it("still shows image-only user messages without a text bubble", () => {
    const mediaTurn = turn("turn-media", "", 100);
    mediaTurn.userMessage.structuredContent = [
      {
        type: "image",
        mimeType: "image/png",
        data: "aaaa",
      },
    ];
    renderWithI18n(
      <MessageList turns={[mediaTurn]} userName="Eric" isResponding={false} />,
    );

    expect(screen.getByRole("img")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /复制|Copy/ })).toBeNull();
  });

  it("divides the thread where the answering model changed", () => {
    renderWithI18n(
      <MessageList
        turns={[turn("turn-1", "First", 100), turn("turn-2", "Second", 200)]}
        modelChanges={[
          {
            id: "change-1",
            afterTurnCount: 1,
            modelName: "Smart",
            createdAt: 150,
          },
        ]}
        userName="Eric"
        isResponding={false}
      />,
    );

    const divider = screen.getByRole("separator", {
      name: /已切换到 Smart|Switched to Smart/,
    });
    const [first, second] = screen.getAllByText(/First|Second/);
    // The divider separates the turns it was recorded between, rather than
    // landing at either end of the thread.
    expect(first!.compareDocumentPosition(divider)).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );
    expect(second!.compareDocumentPosition(divider)).toBe(
      Node.DOCUMENT_POSITION_PRECEDING,
    );
  });

  it("compresses consecutive reads into a second-level disclosure", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <MessageList
        turns={[
          turn("turn-1", "Read the reports", 100, [
            completedReadItem("read-1", "a.md", 200),
            completedReadItem("read-2", "b.md", 300),
            completedReadItem("read-3", "c.md", 400),
            completedReadItem("read-4", "d.md", 500),
          ]),
        ]}
        userName="Eric"
        isResponding={false}
      />,
    );

    await user.click(
      screen.getByRole("button", {
        name: /文件读取完成|File reading complete/,
      }),
    );
    const readBatch = screen.getByRole("button", {
      name: /读取 4 个文件|Read 4 files/,
    });
    expect(
      screen.queryByRole("button", { name: /读取\s*a\.md|Read\s*a\.md/ }),
    ).toBeNull();

    await user.click(readBatch);
    expect(
      screen.getByRole("button", { name: /读取\s*a\.md|Read\s*a\.md/ }),
    ).toBeVisible();
    expect(
      screen.getByRole("button", { name: /读取\s*d\.md|Read\s*d\.md/ }),
    ).toBeVisible();
  });

  it("folds reads, edits, and commands into one collapsed phase, each still distinct once expanded", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <MessageList
        turns={[
          turn("turn-1", "Update and verify the document", 100, [
            completedReadItem("read-1", "report.md", 200),
            completedEditItem("edit-1", "report.md", 300),
            completedEditItem("edit-2", "summary.md", 400),
            completedCommandItem("command-1", "pnpm lint", 500),
            completedCommandItem("command-2", "pnpm test", 600),
          ]),
        ]}
        userName="Eric"
        isResponding={false}
      />,
    );

    expect(
      screen.queryByRole("button", {
        name: /文件读取完成|File reading complete/,
      }),
    ).toBeNull();
    expect(
      screen.queryByRole("button", { name: /已修改 2 个文件|Changed 2 files/ }),
    ).toBeNull();
    expect(
      screen.queryByRole("button", { name: /已执行 2 条命令|Ran 2 commands/ }),
    ).toBeNull();

    await user.click(
      screen.getByRole("button", { name: /已完成的操作|Completed activity/ }),
    );

    expect(
      screen.getByRole("button", {
        name: /文件读取完成|File reading complete/,
      }),
    ).toBeVisible();
    expect(
      screen.getByRole("button", { name: /已修改 2 个文件|Changed 2 files/ }),
    ).toBeVisible();
    expect(
      screen.getByRole("button", { name: /已执行 2 条命令|Ran 2 commands/ }),
    ).toBeVisible();
  });

  it("surfaces a domain-neutral current file while exploration is streaming", () => {
    renderWithI18n(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "Inspect the entry point",
            100,
            [
              thoughtItem(
                "thought-1",
                "Locating the application entry point",
                200,
              ),
              activeReadItem("read-1", "reports/q2.pdf", 300),
            ],
            "streaming",
          ),
        ]}
        userName="Eric"
        isResponding
      />,
    );

    const activity = screen.getByRole("button", {
      name: /正在读取 q2\.pdf|Reading q2\.pdf/,
    });
    expect(activity).toHaveTextContent(
      /1 个文件 · 1 次分析|1 file · 1 analysis step/,
    );
  });

  it("reveals only the live thought suffix and settles it before the next activity", () => {
    const view = renderWithI18n(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "Inspect",
            100,
            [thoughtItem("thought-1", "Checking", 200)],
            "streaming",
          ),
        ]}
        userName="Eric"
        isResponding
      />,
    );

    expect(
      Array.from(
        view.container.querySelectorAll("[data-stream-thought-reveal]"),
      ).map((node) => node.textContent),
    ).toEqual(["Checking"]);

    view.rerender(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "Inspect",
            100,
            [thoughtItem("thought-1", "Checking files", 200)],
            "streaming",
          ),
        ]}
        userName="Eric"
        isResponding
      />,
    );

    expect(
      Array.from(
        view.container.querySelectorAll("[data-stream-thought-reveal]"),
      ).map((node) => node.textContent),
    ).toEqual([" files"]);

    view.rerender(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "Inspect",
            100,
            [
              thoughtItem("thought-1", "Checking files", 200),
              toolCallItem("tool-1", 300),
            ],
            "streaming",
          ),
        ]}
        userName="Eric"
        isResponding
      />,
    );

    expect(
      view.container.querySelector("[data-stream-thought-reveal]"),
    ).toBeNull();
  });

  it("condenses interleaved analysis and file reads into one expandable activity timeline", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <MessageList
        turns={[
          turn("turn-1", "Inspect the project", 100, [
            thoughtItem("thought-1", "Checking project configuration", 200),
            completedReadItem("read-1", "Cargo.toml", 300),
            thoughtItem("thought-2", "Finding the relevant source", 400),
            completedReadItem("read-2", "src/main.rs", 500),
            assistantItem("assistant-1", "Done", 600),
          ]),
        ]}
        userName="Eric"
        isResponding={false}
      />,
    );

    const activity = screen.getByRole("button", {
      name: /文件读取完成|File reading complete/,
    });
    expect(activity).toHaveTextContent(
      /2 个文件 · 2 次分析|2 files · 2 analysis steps/,
    );
    expect(screen.queryByText("Checking project configuration")).toBeNull();

    await user.click(activity);
    expect(screen.getByText("Cargo.toml")).toBeVisible();
    expect(screen.getByText("main.rs")).toBeVisible();
    const firstThought = screen.getByRole("button", {
      name: /Checking project configuration/,
    });
    const secondThought = screen.getByRole("button", {
      name: /Finding the relevant source/,
    });
    await user.click(firstThought);
    expect(screen.getAllByText("Checking project configuration")).toHaveLength(
      2,
    );

    await user.click(secondThought);
    expect(screen.getAllByText("Checking project configuration")).toHaveLength(
      1,
    );
    expect(screen.getAllByText("Finding the relevant source")).toHaveLength(2);
  });

  it("shows the running indicator while working but hides it as the answer streams", () => {
    vi.useFakeTimers();
    vi.setSystemTime(32_100);
    const view = renderWithI18n(
      <MessageList
        turns={[turn("turn-1", "hello", 100, [], "streaming")]}
        userName="Eric"
        isResponding
      />,
    );
    // Waiting for the first output: the indicator stands in for the empty turn.
    expect(screen.getByLabelText(/正在运行|is working/)).toBeInTheDocument();
    expect(document.body).toHaveTextContent(
      `${appI18n.t("chat.elapsedTime")} 32s`,
    );
    act(() => vi.advanceTimersByTime(1_000));
    expect(document.body).toHaveTextContent(
      `${appI18n.t("chat.elapsedTime")} 33s`,
    );

    // Answer body streaming in: the growing text is signal enough, so it hides.
    view.rerender(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "hello",
            100,
            [assistantItem("assistant-1", "Mock", 200)],
            "streaming",
          ),
        ]}
        userName="Eric"
        isResponding
      />,
    );
    expect(
      screen.queryByLabelText(/正在运行|is working/),
    ).not.toBeInTheDocument();

    // Back to working — a tool call trails the text — so the indicator returns.
    view.rerender(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "hello",
            100,
            [
              assistantItem("assistant-1", "Mock", 200),
              toolCallItem("tool-1", 300),
            ],
            "streaming",
          ),
        ]}
        userName="Eric"
        isResponding
      />,
    );
    expect(screen.getByLabelText(/正在运行|is working/)).toBeInTheDocument();

    // Clears once the turn settles and the agent is no longer responding.
    view.rerender(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "hello",
            100,
            [assistantItem("assistant-1", "Mock", 200)],
            "completed",
          ),
        ]}
        userName="Eric"
        isResponding={false}
      />,
    );
    expect(
      screen.queryByLabelText(/正在运行|is working/),
    ).not.toBeInTheDocument();
  });

  it("reports the retry count in the running indicator, even under streamed text", () => {
    vi.useFakeTimers();
    vi.setSystemTime(65_100);
    const retried: ChatTurn = {
      ...turn(
        "turn-1",
        "hello",
        100,
        [assistantItem("assistant-1", "Half an answer", 200)],
        "streaming",
      ),
      retry: { retry: 1, maxRetries: 3 },
    };
    const view = renderWithI18n(
      <MessageList turns={[retried]} userName="Eric" isResponding />,
    );
    // The stalled attempt left an assistant message last, which would normally
    // hide the indicator; the retry keeps it and replaces the rotating phrase.
    const indicator = screen.getByLabelText(/正在运行|is working/);
    expect(indicator).toHaveTextContent(
      appI18n.t("chat.turnRetrying", { retry: 1, maxRetries: 3 }),
    );
    expect(indicator).toHaveTextContent(
      `${appI18n.t("chat.elapsedTime")} 1m 05s`,
    );
    // The working dots give way to a slowly breathing Wi-Fi icon: the agent is
    // unreachable, not busy.
    const wifi = within(indicator).getByRole("img", {
      name: appI18n.t("chat.turnRetryUnreachable"),
    });
    expect(wifi).toHaveClass("animate-retry-pulse");
    expect(
      within(indicator).queryByRole("img", { name: /正在运行|running/i }),
    ).not.toBeInTheDocument();

    // Settled: the indicator goes and the retry marker leaves no ending of its own.
    view.rerender(
      <MessageList
        turns={[{ ...retried, status: "completed", stopReason: "end_turn" }]}
        userName="Eric"
        isResponding={false}
      />,
    );
    expect(
      screen.queryByLabelText(/正在运行|is working/),
    ).not.toBeInTheDocument();
    expect(document.body).not.toHaveTextContent("1/3");
  });

  it("ends a turn whose every retry stalled with a slashed Wi-Fi icon", () => {
    renderWithI18n(
      <MessageList
        turns={[
          {
            ...turn("turn-1", "hello", 100, [], "failed"),
            error: appI18n.t("errors.agent_timed_out"),
            retry: { retry: 3, maxRetries: 3, exhausted: true },
          },
        ]}
        userName="Eric"
        isResponding={false}
      />,
    );

    const ending = screen
      .getByRole("img", { name: appI18n.t("chat.turnRetryUnreachable") })
      .closest("p");
    expect(ending).toHaveClass("text-destructive");
    expect(ending).toHaveTextContent(
      appI18n.t("chat.turnRetriesExhausted", { maxRetries: 3 }),
    );
    // Nothing still breathes once the turn is over.
    expect(document.querySelector(".animate-retry-pulse")).toBeNull();
  });

  it("ends a turn the agent kept working on with its own warning, not the retries-exhausted ending", () => {
    renderWithI18n(
      <MessageList
        turns={[
          {
            ...turn("turn-1", "hello", 100, [], "failed"),
            error: appI18n.t("errors.agent_not_stopped"),
            retry: { retry: 1, maxRetries: 3 },
          },
        ]}
        userName="Eric"
        isResponding={false}
      />,
    );

    const ending = screen
      .getByText(appI18n.t("errors.agent_not_stopped"))
      .closest("p");
    expect(ending).toHaveClass("text-destructive");
    expect(
      screen.queryByRole("img", {
        name: appI18n.t("chat.turnRetryUnreachable"),
      }),
    ).not.toBeInTheDocument();
    expect(document.body).not.toHaveTextContent(
      appI18n.t("chat.turnRetriesExhausted", { maxRetries: 3 }),
    );
  });

  it("renders streamed assistant text as markdown while keeping the thread responsive", () => {
    renderWithI18n(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "hello",
            100,
            [
              assistantItem(
                "assistant-1",
                "# Live heading\n\nStill streaming.",
                200,
              ),
            ],
            "streaming",
          ),
        ]}
        userName="Eric"
        isResponding
      />,
    );

    expect(
      screen.getByRole("heading", { level: 1, name: "Live heading" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Still streaming.")).toBeInTheDocument();
  });

  it("flushes a previous text item's literal marker while the turn continues with a tool", () => {
    renderWithI18n(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "hello",
            100,
            [
              assistantItem("assistant-1", "Use literal *", 200),
              toolCallItem("tool-1", 300),
            ],
            "streaming",
          ),
        ]}
        userName="Eric"
        isResponding
      />,
    );

    expect(screen.getByText("Use literal *")).toBeInTheDocument();
  });

  it("keeps following when the content or the viewport changes size", () => {
    // Notifications reach only the observers that actually watch the resized target, so a
    // viewport-only resize still proves the transcript itself is observed for tail following.
    const observers = new Map<Element, ResizeObserverCallback[]>();
    class TestResizeObserver implements ResizeObserver {
      constructor(private readonly callback: ResizeObserverCallback) {}

      observe(target: Element) {
        observers.set(target, [
          ...(observers.get(target) ?? []),
          this.callback,
        ]);
      }

      /** Every observer in this test lives for the whole render. */
      unobserve() {}

      /** Testing Library owns unmount cleanup after the assertion. */
      disconnect() {}

      /** This test drives the callbacks directly, so no queued records exist. */
      takeRecords() {
        return [];
      }
    }
    vi.stubGlobal("ResizeObserver", TestResizeObserver);
    /** Delivers one resize notification to every observer watching `target`. */
    const resize = (target: Element) =>
      act(() => {
        for (const callback of observers.get(target) ?? []) {
          callback([], {} as ResizeObserver);
        }
      });

    const view = renderWithI18n(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "hello",
            100,
            [assistantItem("assistant-1", "Mock", 200)],
            "streaming",
          ),
        ]}
        userName="Eric"
        isResponding
      />,
    );
    const list = screen.getByTestId("message-list");
    const content = list.firstElementChild as HTMLElement;
    Object.defineProperty(list, "scrollHeight", {
      configurable: true,
      value: 480,
    });
    list.scrollTop = 0;

    resize(content);

    expect(list.scrollTop).toBe(480);

    Object.defineProperty(list, "scrollHeight", {
      configurable: true,
      value: 560,
    });
    view.rerender(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "hello",
            100,
            [assistantItem("assistant-1", "Mock final code", 200)],
            "completed",
          ),
        ]}
        userName="Eric"
        isResponding={false}
      />,
    );
    resize(content);

    expect(list.style.scrollBehavior).toBe("auto");
    expect(list.scrollTop).toBe(560);

    // A programmatic scroll event can arrive after another fast content growth.
    // It must not look like a reader abandoning the live tail.
    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 100,
    });
    Object.defineProperty(list, "scrollHeight", {
      configurable: true,
      value: 720,
    });
    list.scrollTop = 460;
    fireEvent.scroll(list);
    resize(content);

    expect(list.scrollTop).toBe(720);

    Object.defineProperty(list, "scrollHeight", {
      configurable: true,
      value: 800,
    });
    list.scrollTop = 0;
    fireEvent.wheel(list, { deltaY: -120 });
    fireEvent.scroll(list);
    resize(content);

    expect(list.scrollTop).toBe(0);

    // A surface pinned above the composer — the workflow step card — takes height away from the
    // transcript viewport without touching the rendered content. A reader parked on the tail must
    // keep the newest lines in view instead of losing them below the fold and behind that surface.
    Object.defineProperty(list, "scrollHeight", {
      configurable: true,
      value: 900,
    });
    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 400,
    });
    list.scrollTop = 500;
    fireEvent.scroll(list);

    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 250,
    });
    resize(list);

    expect(list.scrollTop).toBe(900);

    // The same shrink must not yank a reader who scrolled up away from their place.
    fireEvent.wheel(list, { deltaY: -120 });
    list.scrollTop = 120;
    fireEvent.scroll(list);
    resize(list);

    expect(list.scrollTop).toBe(120);
  });

  it("pauses following after a keyboard page up and resumes after returning to the tail", () => {
    const observers = new Map<Element, ResizeObserverCallback[]>();
    class TestResizeObserver implements ResizeObserver {
      constructor(private readonly callback: ResizeObserverCallback) {}

      observe(target: Element) {
        observers.set(target, [
          ...(observers.get(target) ?? []),
          this.callback,
        ]);
      }

      /** Every observer in this test lives for the whole render. */
      unobserve() {}

      /** Testing Library owns unmount cleanup after the assertion. */
      disconnect() {}

      /** This test drives the callbacks directly, so no queued records exist. */
      takeRecords() {
        return [];
      }
    }
    vi.stubGlobal("ResizeObserver", TestResizeObserver);
    const resize = (target: Element) =>
      act(() => {
        for (const callback of observers.get(target) ?? []) {
          callback([], {} as ResizeObserver);
        }
      });

    renderWithI18n(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "hello",
            100,
            [assistantItem("assistant-1", "Mock", 200)],
            "completed",
          ),
        ]}
        userName="Eric"
        isResponding={false}
      />,
    );
    const list = screen.getByTestId("message-list");
    const content = list.firstElementChild as HTMLElement;
    Object.defineProperty(list, "scrollHeight", {
      configurable: true,
      value: 900,
    });
    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 400,
    });
    // The reader starts parked on the live tail.
    list.scrollTop = 500;
    fireEvent.scroll(list);

    // No pointer or wheel gesture: the keyboard alone scrolls up. Browsers animate the page up,
    // and an early frame can still sit inside the tail tolerance before the next ones leave it.
    fireEvent.keyDown(list, { key: "PageUp" });
    list.scrollTop = 490;
    fireEvent.scroll(list);
    list.scrollTop = 325;
    fireEvent.scroll(list);

    // The step bar then takes 30px from the viewport. A keyboard reader must stay where they
    // are, exactly like the wheel/pointer reader covered above.
    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 370,
    });
    resize(list);
    expect(list.scrollTop).toBe(325);

    // Returning to the bottom brings the live tail back into view and resumes following.
    fireEvent.keyDown(list, { key: "End" });
    list.scrollTop = 530;
    fireEvent.scroll(list);
    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 340,
    });
    resize(list);
    expect(list.scrollTop).toBe(900);

    // A reader still parked on the tail also keeps following when the viewport shrinks again.
    Object.defineProperty(list, "scrollHeight", {
      configurable: true,
      value: 960,
    });
    resize(content);
    expect(list.scrollTop).toBe(960);
  });

  it("stops chasing the tail once the reader scrolls up mid-stream", () => {
    const view = renderWithI18n(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "hello",
            100,
            [assistantItem("assistant-1", "Mock", 200)],
            "streaming",
          ),
        ]}
        userName="Eric"
        isResponding
      />,
    );
    const list = screen.getByTestId("message-list");
    Object.defineProperty(list, "scrollHeight", {
      configurable: true,
      value: 240,
    });
    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 100,
    });

    // An upward wheel gesture is the user intent; scroll events alone can also
    // come from the component's own tail correction.
    fireEvent.wheel(list, { deltaY: -120 });
    list.scrollTop = 0;
    fireEvent.scroll(list);

    view.rerender(
      <MessageList
        turns={[
          turn(
            "turn-1",
            "hello",
            100,
            [assistantItem("assistant-1", "Mock response", 200)],
            "streaming",
          ),
        ]}
        userName="Eric"
        isResponding
      />,
    );

    expect(list.scrollTop).toBe(0);
  });

  it("re-pins to the newest message when the user sends while scrolled up", () => {
    const first = turn("turn-1", "hello", 100, [
      assistantItem("assistant-1", "Mock response", 200),
    ]);
    const view = renderWithI18n(
      <MessageList turns={[first]} userName="Eric" isResponding={false} />,
    );
    const list = screen.getByTestId("message-list");
    Object.defineProperty(list, "scrollHeight", {
      configurable: true,
      value: 240,
    });
    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 100,
    });
    fireEvent.wheel(list, { deltaY: -120 });
    list.scrollTop = 0;
    fireEvent.scroll(list);

    view.rerender(
      <MessageList
        turns={[first, turn("turn-2", "Follow-up", 300, [], "streaming")]}
        userName="Eric"
        isResponding={false}
      />,
    );

    expect(list.scrollTop).toBe(240);
  });
});

describe("ConversationNavigator", () => {
  const turns = [
    turn("turn-1", "**First** question", 100, [
      assistantItem(
        "assistant-1",
        "```markdown\n# First answer\n\nWith `code` and [docs](https://example.com)\n```",
        200,
      ),
    ]),
    turn("turn-2", "Second question", 300, [
      assistantItem("assistant-2", "Second answer", 400),
    ]),
    turn("turn-3", "Third question", 500, [
      assistantItem("assistant-3", "Third answer", 600),
    ]),
  ];

  /** Keeps navigation state local so repeated clicks exercise the real hover-to-boundary transition. */
  function StatefulNavigator() {
    const [activeAnchorId, setActiveAnchorId] = useState("turn-2:user");
    return (
      <ConversationNavigator
        turns={turns}
        activeAnchorId={activeAnchorId}
        isAtTail
        onNavigate={setActiveAnchorId}
        onNavigateToTail={() => {}}
      />
    );
  }

  it("keeps the active tick visible when the embedded rail shrinks without navigating", () => {
    const callbacks = new Map<Element, () => void>();
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(private readonly notify: ResizeObserverCallback) {}
        observe(target: Element) {
          callbacks.set(target, () => this.notify([], this));
        }
        unobserve() {}
        disconnect() {}
      },
    );
    const navigate = vi.fn();
    renderWithI18n(
      <TooltipProvider>
        <ConversationNavigator
          placement="container"
          turns={turns}
          activeAnchorId="turn-2:user"
          isAtTail={false}
          onNavigate={navigate}
          onNavigateToTail={navigate}
        />
      </TooltipProvider>,
    );
    const list = screen.getByTestId("conversation-anchor-list");
    const active = list.querySelector<HTMLElement>(
      '[aria-current="location"]',
    )!;
    Object.defineProperties(active, {
      offsetTop: { value: 33 },
      offsetHeight: { value: 16 },
    });
    const resize = (height: number) => {
      Object.defineProperty(list, "clientHeight", {
        configurable: true,
        value: height,
      });
      callbacks.get(list)!();
    };
    resize(96);
    resize(18);
    expect(list.scrollTop).toBe(31);
    list.scrollTop = 60;
    resize(18);
    expect(list.scrollTop).toBe(60);
    resize(14);
    expect(list.scrollTop).toBe(33);
    expect(navigate).not.toHaveBeenCalled();
  });

  it("moves one anchor at a time and keeps disabled boundary controls visible", async () => {
    const user = userEvent.setup();
    const onNavigate = vi.fn();
    const view = renderWithI18n(
      <TooltipProvider>
        <ConversationNavigator
          turns={turns}
          activeAnchorId="turn-2:user"
          isAtTail
          onNavigate={onNavigate}
          onNavigateToTail={() => {}}
        />
      </TooltipProvider>,
    );

    const previousButton = screen.getByRole("button", {
      name: /上一条消息|Previous message/,
    });
    const nextButton = screen.getByRole("button", {
      name: /下一条消息|Next message/,
    });
    await user.click(previousButton);
    await user.click(nextButton);

    expect(onNavigate.mock.calls).toEqual([
      ["turn-1:response"],
      ["turn-2:response"],
    ]);

    view.rerender(
      <TooltipProvider>
        <ConversationNavigator
          turns={turns}
          activeAnchorId="turn-1:user"
          isAtTail
          onNavigate={onNavigate}
          onNavigateToTail={() => {}}
        />
      </TooltipProvider>,
    );
    expect(previousButton).toBeDisabled();
    expect(previousButton).toBeVisible();
    expect(previousButton).toHaveAccessibleName(
      /这是第一条消息|This is the first message/,
    );
    expect(nextButton).toBeEnabled();
    await user.hover(previousButton.parentElement!);
    expect(
      await screen.findByText(/这是第一条消息|This is the first message/),
    ).toBeVisible();

    view.rerender(
      <TooltipProvider>
        <ConversationNavigator
          turns={turns}
          activeAnchorId="turn-3:response"
          isAtTail
          onNavigate={onNavigate}
          onNavigateToTail={() => {}}
        />
      </TooltipProvider>,
    );
    expect(previousButton).toBeEnabled();
    expect(nextButton).toBeDisabled();
    expect(nextButton).toBeVisible();
    expect(nextButton).toHaveAccessibleName(
      /已到达对话底部|You're at the bottom of the conversation/,
    );
    await user.hover(nextButton.parentElement!);
    expect(
      await screen.findByTestId("conversation-navigation-end-hint"),
    ).toHaveTextContent(
      /已到达对话底部|You're at the bottom of the conversation/,
    );
  });

  it("opens the boundary hint when repeated clicks disable the button under the pointer", async () => {
    const user = userEvent.setup();
    renderWithI18n(
      <TooltipProvider>
        <StatefulNavigator />
      </TooltipProvider>,
    );

    const previousButton = screen.getByRole("button", {
      name: /上一条消息|Previous message/,
    });
    await user.click(previousButton);
    await user.click(previousButton);
    expect(previousButton).toBeDisabled();
    expect(
      await screen.findByText(/这是第一条消息|This is the first message/),
    ).toBeVisible();

    const nextButton = screen.getByRole("button", {
      name: /下一条消息|Next message/,
    });
    for (let index = 0; index < 5; index += 1) await user.click(nextButton);
    expect(nextButton).toBeDisabled();
    expect(
      await screen.findByTestId("conversation-navigation-end-hint"),
    ).toHaveTextContent(
      /已到达对话底部|You're at the bottom of the conversation/,
    );
  });

  it("uses the final downward action to reach the thread tail", async () => {
    const user = userEvent.setup();
    const onNavigate = vi.fn();
    const onNavigateToTail = vi.fn();
    const view = renderWithI18n(
      <TooltipProvider>
        <ConversationNavigator
          turns={turns}
          activeAnchorId="turn-3:response"
          isAtTail={false}
          onNavigate={onNavigate}
          onNavigateToTail={onNavigateToTail}
        />
      </TooltipProvider>,
    );

    const nextButton = screen.getByRole("button", {
      name: /滚动到底部|Scroll to bottom/,
    });
    expect(nextButton).toBeEnabled();
    await user.hover(nextButton.parentElement!);
    expect(
      await screen.findByTestId("conversation-navigation-end-hint"),
    ).toHaveTextContent(/滚动到底部|Scroll to bottom/);
    await user.click(nextButton);
    expect(onNavigate).not.toHaveBeenCalled();
    expect(onNavigateToTail).toHaveBeenCalledOnce();
    expect(
      screen.getByTestId("conversation-navigation-end-hint"),
    ).toHaveTextContent(/滚动到底部|Scroll to bottom/);

    view.rerender(
      <TooltipProvider>
        <ConversationNavigator
          turns={turns}
          activeAnchorId="turn-3:response"
          isAtTail
          onNavigate={onNavigate}
          onNavigateToTail={onNavigateToTail}
        />
      </TooltipProvider>,
    );
    expect(nextButton).toBeDisabled();
    expect(nextButton).toHaveAccessibleName(
      /已到达对话底部|You're at the bottom of the conversation/,
    );
    expect(
      screen.getByTestId("conversation-navigation-end-hint"),
    ).toHaveTextContent(
      /已到达对话底部|You're at the bottom of the conversation/,
    );
    expect(screen.getByTestId("conversation-navigation-end-hint")).toHaveClass(
      "animate-in",
      "fade-in-0",
      "duration-300",
    );
  });

  it("shows no question heading in previews and labels responses as Ora", () => {
    renderWithI18n(
      <ConversationNavigator
        turns={turns}
        activeAnchorId="turn-2:user"
        isAtTail
        onNavigate={() => {}}
        onNavigateToTail={() => {}}
      />,
    );

    fireEvent.mouseEnter(
      screen.getByRole("button", { name: /问题 1|Question 1/ }),
      { clientY: 10 },
    );
    const questionPreview = screen.getByTestId("conversation-anchor-preview");
    expect(questionPreview).toHaveTextContent("First question");
    expect(questionPreview.querySelector("strong")).toHaveTextContent("First");
    expect(questionPreview).not.toHaveTextContent(/问题 1|Question 1/);

    fireEvent.mouseEnter(
      screen.getByRole("button", { name: /回复 1|Response 1/ }),
      { clientY: 10 },
    );
    const responsePreview = screen.getByTestId("conversation-anchor-preview");
    expect(responsePreview).toHaveTextContent(
      "OraFirst answer With code and docs",
    );
    expect(responsePreview.querySelector("p.font-semibold")).toHaveTextContent(
      "First answer",
    );
    expect(responsePreview.querySelector("code")).toHaveTextContent("code");
    expect(responsePreview.querySelector("a")).toBeNull();
    expect(responsePreview.querySelector("pre")).toBeNull();
    expect(responsePreview).not.toHaveTextContent(/回复 1|Response 1/);
  });

  it("parses complete Markdown before visually clipping long previews", () => {
    const longMarkdown = `${"prefix ".repeat(20)}**complete marker**`;
    const longTurns = [
      turn("long-1", "Question", 100, [
        assistantItem("long-answer", longMarkdown, 200),
      ]),
      turns[1],
      turns[2],
    ];
    renderWithI18n(
      <ConversationNavigator
        turns={longTurns}
        activeAnchorId="long-1:response"
        isAtTail
        onNavigate={() => {}}
        onNavigateToTail={() => {}}
      />,
    );

    fireEvent.mouseEnter(
      screen.getByRole("button", { name: /回复 1|Response 1/ }),
      { clientY: 10 },
    );
    expect(
      screen.getByTestId("conversation-anchor-preview").querySelector("strong"),
    ).toHaveTextContent("complete marker");
  });

  it("renders fenced code as an unframed compact excerpt", () => {
    const codeTurns = [
      turn("code-1", "Question", 100, [
        assistantItem(
          "code-answer",
          "```python\n# Python example\ndef fibonacci(n):\n    return n\n```",
          200,
        ),
      ]),
      turns[1],
      turns[2],
    ];
    renderWithI18n(
      <ConversationNavigator
        turns={codeTurns}
        activeAnchorId="code-1:response"
        isAtTail
        onNavigate={() => {}}
        onNavigateToTail={() => {}}
      />,
    );

    fireEvent.mouseEnter(
      screen.getByRole("button", { name: /回复 1|Response 1/ }),
      { clientY: 10 },
    );
    const codeBlock = screen
      .getByTestId("conversation-anchor-preview")
      .querySelector("[data-preview-code-block]");
    expect(codeBlock).toHaveTextContent(
      "# Python example def fibonacci(n): return n",
    );
    expect(codeBlock).toHaveClass("border-l-2", "pl-2");
    expect(codeBlock).not.toHaveClass("bg-muted", "rounded-sm");
  });
});

import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type * as acp from "@agentclientprotocol/sdk";
import type { ChatTurn, SessionConversation } from "@ora/chat";
import { createChatStore } from "@ora/chat";
import { LocalTransportError, RemoteContractError } from "@ora/contracts";
import { toast } from "@ora/ui";
import type {
  GraphWorkflowNodeStatus,
  WorkflowNodeCompletion,
  WorkflowNodeCompletionBlockerKind,
  WorkflowNodeDeliverableChecklist,
} from "@ora/workflow-runtime";
import { appI18n } from "../../i18n/i18n-instance";
import { AGENT_REF } from "../../test/agent-identity";
import { useComposerInputStore } from "../../state/stores/composer-input-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import {
  createTestQueryClient,
  createHookWrapper,
} from "../../test/hook-harness";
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
import { createAgentMemory, agentHandlers } from "../../test/memory/agents";
import {
  createWorkflowRunMemory,
  workflowRunHandlers,
} from "../../test/memory/workflow-runs";
import { PlatformProvider } from "../../platform";
import { createStubPlatform } from "../../test/stub-platform";
import { RunChatWorkspace } from "./run-chat-workspace";
import { TaskChangesNavigationProvider } from "../diff/task-changes-navigation";
import { RunNodeSessionChat } from "./run-node-session-chat";
import { workflowRunKeys } from "../../state/data/workflow-runs";

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return {
    ...createWorkspaceMemory(),
    ...createSessionMemory(),
    ...createAgentRuntimeMemory(),
    ...createPluginMemory(),
    ...createAgentMemory(),
    ...createWorkflowRunMemory(),
  };
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    getSessionBindings: ({ sessionIds }) => ({
      sessions: sessionIds.map((sessionId) => ({
        type: "not_found" as const,
        sessionId,
      })),
    }),
    ...workspaceHandlers(state),
    ...sessionHandlers(state),
    ...agentRuntimeHandlers(state),
    ...pluginHandlers(state),
    ...agentHandlers(state),
    ...workflowRunHandlers(state),
  };
}

const sessionId = "session-1";
const runId = "run-1";
const nodeId = "node-a";

/** A loaded, quiet conversation so the dock does not stream anything during the test. */
function seededConversation(
  isResponding: boolean,
  turns: ChatTurn[] = [],
  configOptions: acp.SessionConfigOption[] = [],
): SessionConversation {
  return {
    configOptions,
    providerLost: false,
    modelChanges: [],
    historyNotices: [],
    turns,
    availableCommands: [],
    sessionTitle: null,
    sessionUpdatedAt: null,
    isLoaded: true,
    isLoading: false,
    isResponding,
    pendingPermissions: [],
    usage: {
      context: { status: "hidden" },
      lastTurnTokens: { status: "none" },
    },
    error: null,
  };
}

/** A parked turn that settled normally, so the step card is ready to advance. */
function readyCompletion(): WorkflowNodeCompletion {
  return {
    userSeq: 1,
    turnKey: { userSeq: 1, endedSeq: 2 },
    stopReason: "end_turn",
    turnOrigin: "human",
    stopCause: null,
    blockers: [],
    warnings: [],
    outputDigest: "sha256:ready",
    provisional: false,
    ready: true,
    needsConfirmation: false,
  };
}

/**
 * A parked turn with one blocker.
 *
 * `overrides` carries the backend classification (`parkKind`, `stopCause`, `turnOrigin`) so a test
 * can exercise one state of the ADR table without restating the whole snapshot.
 */
function blockedCompletion(
  kind: WorkflowNodeCompletionBlockerKind,
  provisional = false,
  overrides: Partial<WorkflowNodeCompletion> = {},
): WorkflowNodeCompletion {
  return {
    userSeq: 1,
    blockers: [{ kind, params: {} }],
    warnings: [],
    provisional,
    ready: false,
    needsConfirmation: !provisional && kind === "turn_unconfirmed",
    ...overrides,
  };
}

/** The minimal run payload a successfully completed node returns in this fixture. */
function completedRunResponse() {
  return {
    run: {
      id: runId,
      workspaceId: "workspace-1",
      workflowId: "workflow-1",
      snapshotId: "snapshot-1",
      name: "Run 1",
      status: "running" as const,
      state: null,
      input: null,
      output: null,
      error: null,
      payload: null,
      startedAt: 1n,
      finishedAt: null,
      createdAt: 1n,
      updatedAt: 2n,
    },
  };
}

function renderDock(
  status: GraphWorkflowNodeStatus,
  isResponding: boolean,
  turns: ChatTurn[] = [],
  sessionActions?: ReactNode,
  onNodeCompleted?: (nodeId: string) => void,
  configOptions: acp.SessionConfigOption[] = [],
  completion?: WorkflowNodeCompletion,
  nextNodeTitles?: string[],
  handoffPending?: boolean,
  checklist?: {
    enabled?: boolean;
    state?: WorkflowNodeDeliverableChecklist;
  },
) {
  const clientHandlers: TestHandlers =
    createFixtureHandlers(createFixtureState());
  const client = createTestClient(clientHandlers);
  const queryClient = createTestQueryClient();
  const chatStore = createChatStore(client.session);
  chatStore.setState({
    conversations: {
      [sessionId]: seededConversation(isResponding, turns, configOptions),
    },
  });
  /** Builds the dock element for one interaction snapshot. */
  const dock = (overrides?: {
    completion?: WorkflowNodeCompletion;
    checklistEnabled?: boolean;
    checklist?: WorkflowNodeDeliverableChecklist;
  }) => (
    <RunNodeSessionChat
      sessionId={sessionId}
      status={status}
      interaction={{
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        ...((overrides?.completion ?? completion) !== undefined
          ? { completion: overrides?.completion ?? completion }
          : {}),
        ...(nextNodeTitles !== undefined ? { nextNodeTitles } : {}),
        ...(handoffPending === true ? { handoffPending: true } : {}),
        ...((overrides?.checklistEnabled ?? checklist?.enabled) === true
          ? { checklistEnabled: true }
          : {}),
        ...((overrides?.checklist ?? checklist?.state) !== undefined
          ? { checklist: overrides?.checklist ?? checklist?.state }
          : {}),
      }}
      sessionActions={sessionActions}
      onNodeCompleted={onNodeCompleted}
    />
  );
  const view = render(dock(), {
    wrapper: createHookWrapper(client, queryClient, chatStore),
  });
  return {
    client,
    handlers: clientHandlers,
    chatStore,
    queryClient,
    unmount: view.unmount,
    rerenderDock: (overrides?: {
      completion?: WorkflowNodeCompletion;
      checklistEnabled?: boolean;
      checklist?: WorkflowNodeDeliverableChecklist;
    }) => view.rerender(dock(overrides)),
  };
}

/** Renders the same session surface without granting node interaction controls. */
function renderReadOnlyDock() {
  const clientHandlers: TestHandlers =
    createFixtureHandlers(createFixtureState());
  const client = createTestClient(clientHandlers);
  const loadSpy = vi.spyOn(client.session, "load");
  const chatStore = createChatStore(client.session);
  render(
    <RunNodeSessionChat
      sessionId={sessionId}
      status="running"
      sessionActions={<button type="button">返回阶段摘要</button>}
    />,
    {
      wrapper: createHookWrapper(client, createTestQueryClient(), chatStore),
    },
  );
  return loadSpy;
}

describe("RunNodeSessionChat", () => {
  it("opens an unindexed node citation in the run's workspace Files panel", async () => {
    const client = createTestClient(
      createFixtureHandlers(createFixtureState()),
    );
    const chatStore = createChatStore(client.session);
    const turn: ChatTurn = {
      id: "node-turn",
      userMessage: {
        kind: "message",
        role: "user",
        content: "go",
        id: "user",
        createdAt: 1,
      },
      items: [
        {
          kind: "message",
          role: "assistant",
          id: "answer",
          content: "See drafts/active/2433.html",
          createdAt: 2,
        },
      ],
      status: "completed",
      stopReason: "end_turn",
      error: null,
      createdAt: 1,
    };
    chatStore.setState({
      conversations: { [sessionId]: seededConversation(false, [turn]) },
    });
    const open = vi.fn();
    render(
      <PlatformProvider adapter={createStubPlatform()}>
        <TaskChangesNavigationProvider
          onOpenDiff={vi.fn()}
          onOpenWorkspaceFile={open}
        >
          <RunChatWorkspace.Provider
            value={{
              kind: "project",
              projectId: "p1",
              workspaceId: "workspace-t1",
            }}
          >
            <RunNodeSessionChat sessionId={sessionId} status="running" />
          </RunChatWorkspace.Provider>
        </TaskChangesNavigationProvider>
      </PlatformProvider>,
      {
        wrapper: createHookWrapper(client, createTestQueryClient(), chatStore),
      },
    );
    await userEvent.click(
      await screen.findByRole("button", {
        name: /^(打开文件|Open file).*2433\.html/i,
      }),
    );
    expect(open.mock.calls[0]?.[0]).toBe("drafts/active/2433.html");
  });

  // Surfaces are still mounted here and follow the selection.
  afterEach(() =>
    act(() => useWorkspaceSelectionStore.getState().clearSelection()),
  );

  it("forwards the workflow conversation's live diagnostics to the shared panel", async () => {
    const turn: ChatTurn = {
      id: "turn",
      userMessage: {
        kind: "message",
        id: "user",
        role: "user",
        content: "go",
        createdAt: 1,
      },
      items: [
        {
          kind: "message",
          id: "child-message",
          role: "assistant",
          content: "child output",
          createdAt: 1,
          metadata: {
            "opencode/child-session": {
              id: "child",
              parentID: "parent",
              depth: 1,
              title: "Worker",
            },
          },
        },
      ],
      status: "streaming",
      stopReason: null,
      error: null,
      createdAt: 1,
    };
    const { chatStore } = renderDock("running", true, [turn]);
    await act(async () =>
      chatStore.setState((state) => ({
        conversations: {
          ...state.conversations,
          [sessionId]: {
            ...state.conversations[sessionId]!,
            diagnostics: {
              provider: { kind: "retry", attempt: 2 },
              lastActivity: { kind: "message", receivedAt: 100 },
            },
          },
        },
      })),
    );
    await userEvent.setup().click(
      screen.getByRole("button", {
        name: appI18n.t("chat.sessionInformation"),
      }),
    );
    await screen.findByText(appI18n.t("chat.bindingNotFound"));
    expect(screen.getByTestId("run-diagnostics")).toHaveTextContent(
      appI18n.t("chat.diagnosticsRetry", { attempt: 2 }),
    );
    expect(screen.getByTestId("run-diagnostics")).toHaveTextContent(
      appI18n.t("chat.diagnosticsLastActivity"),
    );
    const group = document.querySelector('[data-subagent-group="child"]');
    await userEvent.setup().click(
      screen.getByRole("button", {
        name: `${appI18n.t("chat.bindingLocateChildren")} · Worker`,
      }),
    );
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(
      document.querySelectorAll('[data-subagent-group="child"]'),
    ).toHaveLength(1);
    expect(document.querySelector('[data-subagent-group="child"]')).toBe(group);
    await waitFor(() => expect(group?.querySelector("button")).toHaveFocus());
  });
  it("renders the node session through the ordinary chat surface", () => {
    renderDock("awaiting_input", false);

    expect(screen.getByRole("main")).toHaveClass("flex-1");
    // TipTap exposes the empty-state hint via data-placeholder, not a native input placeholder.
    expect(
      screen
        .getByRole("textbox")
        .querySelector("[data-placeholder]")
        ?.getAttribute("data-placeholder"),
    ).toMatch(/描述一个任务/);
  });

  it("never waits for commands it does not show", async () => {
    const state = createFixtureState();
    state.tasks = [
      { id: "t1", projectId: "p1", workspaceId: "workspace-1", title: "Task" },
    ];
    state.workspaces = [
      {
        id: "workspace-1",
        projectId: "p1",
        kind: "isolated",
        lifecycle: "active",
        directory: { kind: "present", git: "repository" },
      },
    ];
    state.sessions = [
      {
        id: sessionId,
        workspaceId: "workspace-1",
        title: null,
        agentRef: AGENT_REF.opencode,
        status: "stopped",
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    const client = createTestClient(createFixtureHandlers(state));
    const discover = vi.spyOn(client.agentRuntime, "discover");
    const chatStore = createChatStore(client.session);
    chatStore.setState({
      conversations: { [sessionId]: seededConversation(false) },
    });
    useWorkspaceSelectionStore.getState().selectTask("t1", "p1");

    render(
      <RunNodeSessionChat
        sessionId={sessionId}
        status="awaiting_input"
        interaction={{ runId, nodeId, nodeRunId: "shown-attempt" }}
      />,
      {
        wrapper: createHookWrapper(client, createTestQueryClient(), chatStore),
      },
    );

    await waitFor(() => expect(discover).toHaveBeenCalled());
    expect(
      discover.mock.calls.map(([request]) => request.includeCommands),
    ).toEqual([false]);
  });

  it("keeps the node session's authoritative model visible", async () => {
    const nodeSessionOptions: acp.SessionConfigOption[] = [
      {
        id: "model",
        name: "Model",
        category: "model",
        type: "select",
        currentValue: "workflow/node-model",
        options: [{ value: "workflow/node-model", name: "Workflow Model" }],
      },
    ];
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      nodeSessionOptions,
    );

    const modelPicker = screen.getByRole("button", {
      name: appI18n.t("chat.modelSelector.label"),
    });
    expect(modelPicker).toBeDisabled();
    expect(modelPicker).toHaveTextContent("Workflow Model");

    expect(modelPicker).toHaveTextContent("Workflow Model");

    await userEvent.click(modelPicker);
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("explains commands a node session has not loaded yet", async () => {
    const user = userEvent.setup();
    const { chatStore } = renderDock("awaiting_input", false);
    const setCatalog = (availableCommands: acp.AvailableCommand[] | null) =>
      act(() =>
        chatStore.setState(({ conversations }) => ({
          conversations: {
            [sessionId]: { ...conversations[sessionId]!, availableCommands },
          },
        })),
      );
    const textarea = screen.getByRole("textbox");
    setCatalog(null);

    await user.type(textarea, "/review");
    const pending = appI18n.t("chat.actionMenu.commandsPending");
    expect(await screen.findByText(pending)).toBeVisible();
    expect(textarea.querySelector(".composer-unsupported-command")).toBeNull();

    setCatalog([]);
    await waitFor(() => expect(screen.queryByText(pending)).toBeNull());
    expect(
      textarea.querySelector(".composer-unsupported-command"),
    ).not.toBeNull();
  });

  it("hides the automatic prompt in the transcript and navigator but keeps human follow-ups", () => {
    renderDock("awaiting_input", false, [
      {
        id: "turn-1",
        userMessage: {
          kind: "message",
          id: "turn-1-user",
          role: "user",
          content: "Inspect the workflow",
          createdAt: 1,
        },
        items: [
          {
            kind: "message",
            id: "turn-1-agent",
            role: "assistant",
            content: "Inspection complete",
            createdAt: 2,
          },
        ],
        status: "completed",
        stopReason: "end_turn",
        error: null,
        createdAt: 1,
      },
      {
        id: "turn-2",
        userMessage: {
          kind: "message",
          id: "turn-2-user",
          role: "user",
          content: "Please clarify",
          createdAt: 3,
        },
        items: [],
        status: "streaming",
        stopReason: null,
        error: null,
        createdAt: 3,
      },
    ]);

    expect(screen.queryByText("Inspect the workflow")).toBeNull();
    expect(screen.getByText("Inspection complete")).toBeVisible();
    expect(screen.getByText("Please clarify")).toBeVisible();
    const anchorList = screen.getByTestId("conversation-anchor-list");
    const navigator = anchorList.closest("nav");
    expect(navigator).not.toBeNull();
    expect(navigator).toHaveClass("absolute", "right-0", "max-h-full");
    expect(navigator).not.toHaveClass("fixed");
    expect(
      anchorList.querySelectorAll("[data-conversation-tick]"),
    ).toHaveLength(2);
  });

  it.each([
    { sentLocally: true, protocolMessageId: undefined },
    { sentLocally: false, protocolMessageId: "ora:workflow-follow-up:123" },
  ])(
    "keeps a first human turn after a failed or damaged replay %o",
    ({ sentLocally, protocolMessageId }) => {
      renderDock("awaiting_input", false, [
        {
          id: "follow-up",
          sentLocally,
          userMessage: {
            kind: "message",
            id: "follow-up-user",
            role: "user",
            content: "Inspect the workflow",
            createdAt: 3,
            ...(protocolMessageId ? { protocolMessageId } : {}),
          },
          items: [
            {
              kind: "message",
              id: "reply",
              role: "assistant",
              content: "Follow-up reply",
              createdAt: 4,
            },
          ],
          status: "completed",
          stopReason: "end_turn",
          error: null,
          createdAt: 3,
        },
      ]);
      expect(screen.getByText("Inspect the workflow")).toBeVisible();
      expect(
        screen
          .getByTestId("conversation-anchor-list")
          .querySelectorAll("[data-conversation-tick]"),
      ).toHaveLength(2);
    },
  );

  it("loads a non-interactive node through the same surface without interaction controls", async () => {
    const loadSpy = renderReadOnlyDock();

    await waitFor(() =>
      expect(loadSpy).toHaveBeenCalledWith({ sessionId }, expect.anything()),
    );
    expect(screen.getByRole("main")).toBeInTheDocument();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByTestId("complete-current-node")).toBeNull();
    expect(
      screen.getByRole("button", { name: "返回阶段摘要" }),
    ).toBeInTheDocument();
  });

  it("keeps the node transcript visible after a followed turn times out", async () => {
    const handlers = createFixtureHandlers(createFixtureState());
    const load = vi.fn(async function* () {
      yield {
        type: "session_update",
        update: {
          sessionUpdate: "user_message_chunk",
          content: { type: "text", text: "Review this node" },
        },
      } as const;
      yield {
        type: "session_update",
        update: {
          sessionUpdate: "agent_message_chunk",
          content: { type: "text", text: "Recorded progress" },
        },
      } as const;
      yield { type: "turn_ended", stopReason: "cancelled" } as const;
      throw new RemoteContractError(
        {
          code: "agent_timed_out",
          params: {},
          requestId: "00000000-0000-4000-8000-000000000000",
        },
        null,
      );
    });
    handlers.loadSession = load;
    const client = createTestClient(handlers);
    const chatStore = createChatStore(client.session, {
      describeError: () => "Turn timed out",
    });
    render(<RunNodeSessionChat sessionId={sessionId} status="failed" />, {
      wrapper: createHookWrapper(client, createTestQueryClient(), chatStore),
    });
    expect(await screen.findByText("Turn timed out")).toBeInTheDocument();
    expect(screen.getByText("Recorded progress")).toBeInTheDocument();
    expect(screen.queryByText("Review this node")).toBeNull();
    expect(chatStore.getState().conversations[sessionId]?.error).toBeNull();
    expect(load).toHaveBeenCalledTimes(1);
  });

  it("does not retry a failed node session load after a runtime fault", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const loadSpy = vi.fn(async function* () {
      yield* [];
      throw new Error("agent session unavailable");
    });
    clientHandlers.loadSession = loadSpy;
    const client = createTestClient(clientHandlers);
    const chatStore = createChatStore(client.session);

    render(
      <RunNodeSessionChat
        sessionId={sessionId}
        status="running"
        sessionActions={<button type="button">返回阶段摘要</button>}
      />,
      {
        wrapper: createHookWrapper(client, createTestQueryClient(), chatStore),
      },
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "agent session unavailable",
    );
    expect(
      screen.queryByRole("status", { name: "正在加载历史记录…" }),
    ).toBeNull();
    expect(loadSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      await new Promise((resolve) => {
        window.setTimeout(resolve, 500);
      });
    });
    expect(loadSpy).toHaveBeenCalledTimes(1);
  });

  it("keeps replaying an empty running session until its automatic prompt appears", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    const loadSpy = vi.spyOn(client.session, "load");
    const chatStore = createChatStore(client.session);
    chatStore.setState({
      conversations: { [sessionId]: seededConversation(false) },
    });

    render(<RunNodeSessionChat sessionId={sessionId} status="running" />, {
      wrapper: createHookWrapper(client, createTestQueryClient(), chatStore),
    });

    expect(
      screen.getByRole("status", { name: "正在加载历史记录…" }),
    ).toBeInTheDocument();

    await waitFor(
      () => {
        expect(loadSpy.mock.calls.length).toBeGreaterThanOrEqual(2);
        expect(loadSpy).toHaveBeenLastCalledWith(
          { sessionId },
          expect.anything(),
        );
      },
      { timeout: 1_500 },
    );
    expect(
      screen.getByRole("status", { name: "正在加载历史记录…" }),
    ).toBeInTheDocument();
    expect(screen.queryByText("尚无消息")).toBeNull();
  });

  it("reveals a running node session as soon as its first turn is available", () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    const chatStore = createChatStore(client.session);
    chatStore.setState({
      conversations: { [sessionId]: seededConversation(false) },
    });
    render(<RunNodeSessionChat sessionId={sessionId} status="running" />, {
      wrapper: createHookWrapper(client, createTestQueryClient(), chatStore),
    });

    expect(
      screen.getByRole("status", { name: "正在加载历史记录…" }),
    ).toBeInTheDocument();

    act(() => {
      chatStore.setState({
        conversations: {
          [sessionId]: seededConversation(true, [
            {
              id: "turn-1",
              userMessage: {
                kind: "message",
                id: "turn-1-user",
                role: "user",
                content: "Automated workflow prompt",
                createdAt: 1,
              },
              items: [],
              status: "streaming",
              stopReason: null,
              error: null,
              createdAt: 1,
            },
          ]),
        },
      });
    });

    expect(
      screen.queryByRole("status", { name: "正在加载历史记录…" }),
    ).toBeNull();
    expect(screen.queryByText("Automated workflow prompt")).toBeNull();
    expect(
      screen.getByTestId("message-list").querySelector("[data-turn-user]"),
    ).toBeNull();
  });

  it("cancels the session's active prompt instead of aborting its load stream", async () => {
    const { client, chatStore } = renderDock("running", true, [
      {
        id: "turn-1",
        userMessage: {
          kind: "message",
          id: "turn-1-user",
          role: "user",
          content: "Automated workflow prompt",
          createdAt: 1,
        },
        items: [
          {
            kind: "message",
            id: "turn-1-agent",
            role: "assistant",
            content: "Working",
            createdAt: 2,
          },
        ],
        status: "streaming",
        stopReason: null,
        error: null,
        createdAt: 1,
      },
    ]);
    act(() => {
      chatStore.setState((state) => ({
        conversations: {
          ...state.conversations,
          [sessionId]: {
            ...state.conversations[sessionId]!,
            activeTurnId: "turn-live-42",
          },
        },
      }));
    });
    const cancelSpy = vi.spyOn(client.session, "cancelPrompt");

    await userEvent.click(screen.getByRole("button", { name: /停止|stop/i }));

    await waitFor(() =>
      expect(cancelSpy).toHaveBeenCalledWith({
        sessionId,
        nodeRunId: "shown-attempt",
        turnId: "turn-live-42",
      }),
    );
  });

  it("keeps the card fixed while the ordinary message list owns scrolling", () => {
    renderDock("awaiting_input", false, [
      {
        id: "turn-1",
        userMessage: {
          kind: "message",
          id: "turn-1-user",
          role: "user",
          content: "Inspect the workflow",
          createdAt: 1,
        },
        items: [],
        status: "completed",
        stopReason: null,
        error: null,
        createdAt: 1,
      },
    ]);

    expect(screen.getByTestId("message-list")).toHaveClass(
      "h-full",
      "overflow-y-auto",
    );
  });

  it("docks the step bar inside the composer and leaves the composer slot to the caller", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      <button type="button">返回阶段摘要</button>,
    );

    // The pending decision lives inside the composer card as its top strip, so it cannot float
    // over the transcript the way a separate panel did.
    const composer = document.querySelector('[data-slot="composer"]');
    const banner = document.querySelector('[data-slot="composer-banner"]');
    const bar = screen.getByTestId("node-step-bar");
    expect(composer).not.toBeNull();
    expect(composer?.contains(bar)).toBe(true);
    expect(banner?.contains(bar)).toBe(true);

    // One completion entry only: the bar's own primary action, never a second floating button.
    expect(screen.queryByTestId("complete-current-node")).toBeNull();

    const actions = document.querySelector('[data-slot="composer-actions"]');
    const composerContainer = actions?.parentElement?.parentElement;
    expect(actions).not.toBeNull();
    expect(composerContainer).not.toBeNull();
    expect(actions).toHaveClass("shrink-0");
    expect(actions?.parentElement).toHaveClass("flex", "justify-between");
    expect(composerContainer).toContainElement(composer as HTMLElement);
    expect(composerContainer).toHaveClass(
      "mx-auto",
      "max-w-[760px]",
      "min-w-0",
      "w-full",
    );
    expect(
      within(actions as HTMLElement)
        .getAllByRole("button")
        .map(
          (button) => button.getAttribute("aria-label") ?? button.textContent,
        ),
    ).toEqual(["返回阶段摘要"]);
  });

  it("completes the node when the button is clicked while awaiting input", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      readyCompletion(),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    const button = screen.getByTestId("complete-ready-node");
    expect(button).toBeEnabled();
    await userEvent.click(button);

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: false,
      }),
    );
  });

  it("shows completion progress until the request and run refresh settle", async () => {
    let releaseCompletion: () => void = () => {};
    const completionGate = new Promise<void>((resolve) => {
      releaseCompletion = resolve;
    });
    const onNodeCompleted = vi.fn();
    const { handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      onNodeCompleted,
      undefined,
      readyCompletion(),
    );
    vi.spyOn(handlers, "completeWorkflowNode").mockImplementation(async () => {
      await completionGate;
      return {
        run: {
          id: runId,
          workspaceId: "workspace-1",
          workflowId: "workflow-1",
          snapshotId: "snapshot-1",
          name: "Run 1",
          status: "running",
          state: null,
          input: null,
          output: null,
          error: null,
          payload: null,
          startedAt: 1n,
          finishedAt: null,
          createdAt: 1n,
          updatedAt: 2n,
        },
      };
    });

    const button = screen.getByTestId("complete-ready-node");
    await userEvent.click(button);

    await waitFor(() => expect(button).toHaveAttribute("aria-busy", "true"));
    expect(button.querySelector('[data-slot="spinner"]')).not.toBeNull();
    expect(onNodeCompleted).not.toHaveBeenCalled();

    releaseCompletion();

    await waitFor(() => expect(button).toHaveAttribute("aria-busy", "false"));
    expect(onNodeCompleted).toHaveBeenCalledWith(nodeId);
  });

  it("shows a ready step card that completes without force and names the next step", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      readyCompletion(),
      ["Review changes"],
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    const bar = screen.getByTestId("node-step-bar");
    expect(bar).toHaveAttribute("data-tone", "ready");
    expect(bar).toHaveTextContent("本轮已完成，可以完成本步骤");
    const action = screen.getByTestId("complete-ready-node");
    expect(action).toHaveTextContent("完成并进入下一步：Review changes");
    expect(screen.getByTestId("continue-chat")).toHaveTextContent("继续对话");

    await userEvent.click(action);

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: false,
      }),
    );
  });

  it("omits the next step on the last node", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      readyCompletion(),
    );

    const action = screen.getByTestId("complete-ready-node");
    expect(action).toHaveTextContent("完成当前步骤");
    expect(action).not.toHaveTextContent("下一步");
  });

  it("keeps the ordinary completion entry for a node parked without a snapshot", async () => {
    const { client } = renderDock("awaiting_input", false, []);
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    const bar = screen.getByTestId("node-step-bar");
    expect(bar).toHaveTextContent("本步骤还没有完成快照");
    expect(bar).toHaveAttribute("data-tone", "paused");

    await userEvent.click(screen.getByTestId("complete-legacy-node"));

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: false,
      }),
    );
    expect(screen.getByTestId("force-complete-node")).toBeInTheDocument();
  });

  it("reports a rejected completion instead of failing silently", async () => {
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    const { handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      readyCompletion(),
    );
    handlers.completeWorkflowNode = async () => {
      throw new RemoteContractError(
        {
          code: "workflow_node_turn_changed",
          params: {
            nodeId,
            expected: { userSeq: 1, endedSeq: 2 },
            actual: { userSeq: 3, endedSeq: 4 },
          },
          requestId: "550e8400-e29b-41d4-a716-446655440000",
        },
        null,
      );
    };

    await userEvent.click(screen.getByTestId("complete-ready-node"));

    await waitFor(() =>
      expect(errorToast).toHaveBeenCalledWith(
        "本轮对话已变化，请刷新运行后重新确认。",
        { description: undefined, action: undefined },
      ),
    );
    errorToast.mockRestore();
  });

  it("renders file blockers from a rejected completion in the step card", async () => {
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    const { handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      readyCompletion(),
    );
    handlers.completeWorkflowNode = async () => {
      throw new RemoteContractError(
        {
          code: "workflow_node_incomplete",
          params: {
            nodeId,
            blockers: [
              {
                kind: "file_missing",
                params: { path: "reports/plan.md" },
              },
            ],
          },
          requestId: "550e8400-e29b-41d4-a716-446655440001",
        },
        null,
      );
    };

    await userEvent.click(screen.getByTestId("complete-ready-node"));

    expect(await screen.findByText("上次完成被拒绝")).toBeInTheDocument();
    expect(
      screen.getByText("缺少文件：reports/plan.md 不存在。"),
    ).toBeInTheDocument();
    errorToast.mockRestore();
  });

  it("localizes the file baseline warning in the step card", () => {
    renderDock("awaiting_input", false, [], undefined, undefined, undefined, {
      ...readyCompletion(),
      warnings: ["file_check_unavailable"],
    });

    expect(
      screen.getByText(
        "没有找到节点启动时的文件基线，无法判断“必须变更”的文件；只检查了文件是否存在。",
      ),
    ).toBeInTheDocument();
  });

  it.each([
    ["turn_stopped", "已停止：本轮生成被中断。"],
    ["turn_truncated", "被截断：本轮达到输出上限。"],
    ["turn_refused", "拒答：智能体没有完成本轮请求。"],
    ["turn_unknown", "回合未知：没有找到本轮正常结束的记录。"],
    ["structured_invalid", "结构化输出不符合：本轮输出未通过声明的结构校验。"],
    ["output_missing", "没有输出：本轮没有产生声明的输出。"],
  ] as const)(
    "renders the %s blocker as a paused step card",
    (kind, reason) => {
      renderDock(
        "awaiting_input",
        false,
        [],
        undefined,
        undefined,
        undefined,
        blockedCompletion(kind),
      );

      const bar = screen.getByTestId("node-step-bar");
      expect(bar).toHaveAttribute("data-tone", "paused");
      expect(bar).toHaveTextContent("本轮未完成");
      expect(bar).toHaveTextContent(reason);
      expect(screen.getByTestId("continue-current-step")).toBeInTheDocument();
      expect(screen.getByTestId("force-complete-node")).toBeInTheDocument();
      expect(screen.queryByTestId("complete-current-node")).toBeNull();
    },
  );

  it("offers the ordinary completion for a provisional human turn and re-checks it", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("turn_unknown", true, {
        turnOrigin: "human",
        parkKind: "awaiting_user",
      }),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    const bar = screen.getByTestId("node-step-bar");
    expect(bar).toHaveAttribute("data-tone", "waiting");
    expect(bar).toHaveTextContent("本轮仍在收尾，完成时会重新校验");
    expect(within(bar).getByTestId("force-complete-node")).toBeInTheDocument();
    expect(screen.queryByTestId("complete-current-node")).toBeNull();

    await userEvent.click(screen.getByTestId("complete-ready-node"));

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: false,
      }),
    );
  });

  it("confirms a provisional workflow turn instead of completing it plainly", async () => {
    const onNodeCompleted = vi.fn();
    const { client, handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      onNodeCompleted,
      undefined,
      blockedCompletion("turn_unknown", true, {
        turnOrigin: "workflow",
        parkKind: "awaiting_user",
      }),
    );
    vi.spyOn(handlers, "completeWorkflowNode").mockResolvedValue(
      completedRunResponse(),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    const action = screen.getByTestId("confirm-initial-turn");
    expect(action).toHaveTextContent("确认并完成");
    expect(screen.queryByTestId("complete-ready-node")).toBeNull();

    await userEvent.click(action);

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: false,
        confirmInitialTurn: true,
      }),
    );
    await waitFor(() => expect(onNodeCompleted).toHaveBeenCalledWith(nodeId));
  });

  it("keeps the opening step awaiting confirmation instead of offering to advance", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("turn_unconfirmed", false, {
        turnOrigin: "workflow",
        stopCause: null,
        parkKind: "awaiting_user",
      }),
      ["Review changes"],
    );

    const bar = screen.getByTestId("node-step-bar");
    expect(bar).toHaveAttribute("data-tone", "waiting");
    expect(bar).toHaveTextContent(
      "首轮已结束，确认后进入下一步；也可直接在下方回复",
    );
    expect(screen.queryByTestId("complete-ready-node")).toBeNull();
    expect(screen.queryByTestId("force-complete-node")).toBeNull();
    expect(screen.getByTestId("confirm-initial-turn")).toHaveTextContent(
      "确认并完成：Review changes",
    );
    expect(screen.getByTestId("continue-current-step")).toBeInTheDocument();
    expect(screen.queryByTestId("complete-current-node")).toBeNull();
  });

  it("sends the unconfirmed scoped turn when continuing the opening step", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("turn_unconfirmed", false, {
        turnOrigin: "workflow",
        parkKind: "awaiting_user",
      }),
    );
    const promptSpy = vi.spyOn(client.session, "prompt");

    await userEvent.click(screen.getByTestId("continue-current-step"));

    await waitFor(() => expect(promptSpy).toHaveBeenCalledTimes(1));
    const request = promptSpy.mock.calls[0]![0];
    const text = request.prompt
      .flatMap((block) => (block.type === "text" ? [block.text] : []))
      .join("\n");
    expect(text).toContain("首轮结果尚未确认");
    expect(text).toContain("本轮自动回合已经结束");
    expect(text).toContain("不要执行后续节点");
    expect(text).not.toContain("本轮没有正常结束");
  });

  it("confirms the opening step with confirmInitialTurn and without force", async () => {
    const onNodeCompleted = vi.fn();
    const { client, handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      onNodeCompleted,
      undefined,
      blockedCompletion("turn_unconfirmed", false, {
        turnOrigin: "workflow",
        parkKind: "awaiting_user",
      }),
    );
    vi.spyOn(handlers, "completeWorkflowNode").mockResolvedValue(
      completedRunResponse(),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    await userEvent.click(screen.getByTestId("confirm-initial-turn"));

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: false,
        confirmInitialTurn: true,
      }),
    );
    expect(completeSpy).not.toHaveBeenCalledWith(
      expect.objectContaining({ force: true }),
    );
    await waitFor(() => expect(onNodeCompleted).toHaveBeenCalledWith(nodeId));
  });

  it("confirms an accepted agent signal by its id without force", async () => {
    const onNodeCompleted = vi.fn();
    const { client, handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      onNodeCompleted,
      undefined,
      blockedCompletion("agent_confirmation_pending", false, {
        turnOrigin: "human",
        parkKind: "awaiting_user",
        completionPolicy: "agent",
        agentSignal: {
          signalId: "signal-1",
          requestedAt: 1,
          turnKey: { userSeq: 1, endedSeq: 2 },
        },
        requiresAgentConfirmation: true,
        awaitsAgentSignal: false,
      }),
    );
    vi.spyOn(handlers, "completeWorkflowNode").mockResolvedValue(
      completedRunResponse(),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    const button = screen.getByTestId("confirm-agent-completion");
    expect(button).toHaveTextContent("确认并完成");
    await userEvent.click(button);

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: false,
        confirmAgentCompletion: { signalId: "signal-1" },
      }),
    );
    await waitFor(() => expect(onNodeCompleted).toHaveBeenCalledWith(nodeId));
  });

  it("offers continue and the documented force exit for a first turn without a signal", async () => {
    const onNodeCompleted = vi.fn();
    const { client, handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      onNodeCompleted,
      undefined,
      blockedCompletion("turn_unconfirmed", false, {
        turnOrigin: "workflow",
        parkKind: "awaiting_user",
        completionPolicy: "agent",
        awaitsAgentSignal: true,
        requiresAgentConfirmation: false,
      }),
    );
    vi.spyOn(handlers, "completeWorkflowNode").mockResolvedValue(
      completedRunResponse(),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    expect(screen.queryByTestId("confirm-initial-turn")).toBeNull();
    expect(screen.queryByTestId("confirm-agent-completion")).toBeNull();
    await userEvent.click(screen.getByTestId("force-complete-node"));
    await userEvent.click(screen.getByTestId("confirm-force-complete"));

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: true,
        confirmInitialTurn: true,
      }),
    );
    await waitFor(() => expect(onNodeCompleted).toHaveBeenCalledWith(nodeId));
  });

  it("confirms the opening turn together with an accepted agent signal", async () => {
    const onNodeCompleted = vi.fn();
    const { client, handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      onNodeCompleted,
      undefined,
      blockedCompletion("turn_unconfirmed", false, {
        turnOrigin: "workflow",
        parkKind: "awaiting_user",
        completionPolicy: "agent",
        agentSignal: {
          signalId: "signal-1",
          requestedAt: 1,
          turnKey: { userSeq: 1, endedSeq: 2 },
        },
        requiresAgentConfirmation: true,
        awaitsAgentSignal: false,
      }),
    );
    vi.spyOn(handlers, "completeWorkflowNode").mockResolvedValue(
      completedRunResponse(),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    const button = screen.getByTestId("confirm-agent-completion");
    expect(button).toHaveTextContent("确认并完成");
    await userEvent.click(button);

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: false,
        confirmInitialTurn: true,
        confirmAgentCompletion: { signalId: "signal-1" },
      }),
    );
    await waitFor(() => expect(onNodeCompleted).toHaveBeenCalledWith(nodeId));
  });

  it("keeps the interactive verdict blocked turn in the same chat and requires explicit force", async () => {
    const { client } = renderDock(
      "task_blocked",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("task_verdict_failed", false, {
        turnOrigin: "workflow",
        parkKind: "awaiting_user",
        completionPolicy: "agent",
        agentSignal: {
          signalId: "signal-1",
          requestedAt: 1,
          turnKey: { userSeq: 1, endedSeq: 2 },
        },
        blockers: [
          { kind: "turn_unconfirmed", params: {} },
          { kind: "agent_confirmation_pending", params: {} },
          { kind: "task_verdict_failed", params: {} },
        ],
        requiresAgentConfirmation: true,
      }),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");
    expect(screen.getByTestId("node-step-bar")).toHaveTextContent("任务未达标");
    expect(screen.queryByTestId("confirm-agent-completion")).toBeNull();
    expect(screen.getByTestId("continue-current-step")).toBeEnabled();
    expect(screen.queryByTestId("complete-current-node")).toBeNull();
    expect(completeSpy).not.toHaveBeenCalled();
    await userEvent.click(screen.getByTestId("force-complete-node"));
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("本轮任务判定未通过");
    expect(dialog).toHaveTextContent("本次强制放行");
    expect(dialog).not.toHaveTextContent("记录这次确认");
    expect(dialog).not.toHaveTextContent("本轮没有正常结束");
    await userEvent.click(screen.getByTestId("confirm-force-complete"));
    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: true,
        confirmInitialTurn: true,
      }),
    );
  });
  it("switches a passed verdict to continue or audited force when live verification expires", async () => {
    const { client, handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("agent_confirmation_pending", false, {
        turnOrigin: "human",
        parkKind: "awaiting_user",
        completionPolicy: "agent",
        agentSignal: {
          signalId: "signal-1",
          requestedAt: 1,
          turnKey: { userSeq: 1, endedSeq: 2 },
        },
        requiresAgentConfirmation: true,
      }),
    );
    vi.spyOn(handlers, "completeWorkflowNode")
      .mockRejectedValueOnce(
        new RemoteContractError(
          {
            code: "workflow_node_incomplete",
            params: { nodeId, blockers: [{ kind: "task_verdict_expired" }] },
            requestId: "550e8400-e29b-41d4-a716-446655440002",
          },
          null,
        ),
      )
      .mockResolvedValue(completedRunResponse());
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");
    await userEvent.click(screen.getByTestId("confirm-agent-completion"));
    await waitFor(() =>
      expect(screen.getByTestId("node-step-bar")).toHaveTextContent(
        "产出物已变化或无法复核",
      ),
    );
    expect(screen.queryByTestId("confirm-agent-completion")).toBeNull();
    expect(screen.getByTestId("continue-current-step")).toBeEnabled();
    expect(screen.queryByTestId("complete-current-node")).toBeNull();
    await userEvent.click(screen.getByTestId("force-complete-node"));
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("本轮任务判定已过期");
    expect(dialog).toHaveTextContent("本次强制放行");
    expect(dialog).not.toHaveTextContent("本轮没有正常结束");
    await userEvent.click(screen.getByTestId("confirm-force-complete"));
    await waitFor(() =>
      expect(completeSpy).toHaveBeenLastCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: true,
      }),
    );
  });
  it("shows independent output blockers and their consequences before forcing a later failed verdict", async () => {
    const { client, handlers } = renderDock(
      "task_blocked",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("task_verdict_failed", false, {
        turnOrigin: "human",
        parkKind: "abnormal",
        completionPolicy: "agent",
        blockers: [
          { kind: "task_verdict_failed", params: {} },
          { kind: "structured_invalid", params: {} },
          { kind: "output_missing", params: {} },
        ],
      }),
    );
    vi.spyOn(handlers, "completeWorkflowNode").mockResolvedValue(
      completedRunResponse(),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");
    const card = screen.getByTestId("node-step-bar");
    expect(card).toHaveTextContent("任务未达标");
    expect(card).toHaveTextContent("结构化输出不符合");
    expect(card).toHaveTextContent("没有输出");
    expect(card).toHaveTextContent("结构化输出缺失，引用它的下游节点可能失败");
    expect(screen.getByTestId("continue-current-step")).toBeEnabled();
    expect(screen.queryByTestId("confirm-agent-completion")).toBeNull();
    await userEvent.click(screen.getByTestId("force-complete-node"));
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("本轮任务判定未通过");
    expect(dialog).toHaveTextContent("本次强制放行");
    expect(dialog).toHaveTextContent(
      "结构化输出缺失，引用它的下游节点可能失败",
    );
    expect(dialog).not.toHaveTextContent("本轮没有正常结束");
    expect(completeSpy).not.toHaveBeenCalled();
    await userEvent.click(within(dialog).getByTestId("confirm-force-complete"));
    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: true,
      }),
    );
  });
  it("explains a missing verdict and its forced completion in English", async () => {
    await act(async () => {
      await appI18n.changeLanguage("en-US");
    });
    try {
      renderDock(
        "task_blocked",
        false,
        [],
        undefined,
        undefined,
        undefined,
        blockedCompletion("task_verdict_missing", false, {
          turnOrigin: "human",
          parkKind: "awaiting_user",
          completionPolicy: "agent",
        }),
      );
      await userEvent.click(screen.getByTestId("force-complete-node"));
      const dialog = await screen.findByRole("alertdialog");
      expect(dialog).toHaveTextContent("This turn has no valid task verdict");
      expect(dialog).toHaveTextContent(
        "records the forced completion in the run history",
      );
      expect(dialog).not.toHaveTextContent("did not end normally");
    } finally {
      await act(async () => {
        await appI18n.changeLanguage("zh-CN");
      });
    }
  });
  it("shows the abnormal exit instead of a confirmation for a precise stop with a signal", () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("turn_stopped", false, {
        turnOrigin: "human",
        parkKind: "abnormal",
        stopCause: "prompt_timed_out",
        completionPolicy: "agent",
        agentSignal: {
          signalId: "signal-stale",
          requestedAt: 1,
          turnKey: { userSeq: 1, endedSeq: 2 },
        },
        requiresAgentConfirmation: false,
        awaitsAgentSignal: false,
        autoAcceptAgentCompletion: true,
      }),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    const bar = screen.getByTestId("node-step-bar");
    expect(bar).toHaveAttribute("data-tone", "danger");
    expect(bar).toHaveTextContent("上一轮异常结束：超时");
    expect(screen.queryByTestId("confirm-agent-completion")).toBeNull();
    expect(screen.getByTestId("force-complete-node")).toBeInTheDocument();
    expect(completeSpy).not.toHaveBeenCalled();
  });

  it("keeps a user-stopped turn awaiting input instead of reading as an abnormal stop", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("turn_stopped", false, {
        turnOrigin: "human",
        stopCause: "user_stopped",
        parkKind: "awaiting_user",
      }),
    );

    const bar = screen.getByTestId("node-step-bar");
    expect(bar).toHaveAttribute("data-tone", "waiting");
    expect(bar).toHaveTextContent("你已停止本轮");
    expect(bar).not.toHaveTextContent("上一轮异常结束");
    expect(screen.queryByTestId("complete-ready-node")).toBeNull();
    expect(screen.queryByTestId("confirm-initial-turn")).toBeNull();
    expect(screen.getByTestId("continue-current-step")).toBeInTheDocument();
    expect(screen.getByTestId("force-complete-node")).toBeInTheDocument();
  });

  it("sends a scoped turn that does not frame a user stop as a system failure", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("turn_stopped", false, {
        turnOrigin: "human",
        stopCause: "user_stopped",
        parkKind: "awaiting_user",
      }),
    );
    const promptSpy = vi.spyOn(client.session, "prompt");

    await userEvent.click(screen.getByTestId("continue-current-step"));

    await waitFor(() => expect(promptSpy).toHaveBeenCalledTimes(1));
    const request = promptSpy.mock.calls[0]![0];
    const text = request.prompt
      .flatMap((block) => (block.type === "text" ? [block.text] : []))
      .join("\n");
    expect(text).toContain("我主动停止");
    expect(text).toContain("不是系统故障");
    expect(text).not.toContain("上一轮异常结束");
  });

  it.each([
    ["turn_stopped", "prompt_timed_out", "上一轮异常结束：超时"],
    ["turn_truncated", "stream_dropped", "上一轮异常结束：截断"],
    ["turn_unknown", "session_crashed", "上一轮异常结束：会话崩溃"],
    ["turn_refused", null, "上一轮异常结束：拒答"],
    ["turn_unknown", null, "上一轮异常结束：未知"],
    ["structured_invalid", null, "上一轮异常结束：结构化输出不符合"],
    ["output_missing", null, "上一轮异常结束：没有输出"],
  ] as const)(
    "shows %s with stop cause %s as an abnormal stop",
    (blockerKind, stopCause, reason) => {
      renderDock(
        "awaiting_input",
        false,
        [],
        undefined,
        undefined,
        undefined,
        blockedCompletion(blockerKind, false, {
          turnOrigin: "human",
          stopCause,
          parkKind: "abnormal",
        }),
      );

      const bar = screen.getByTestId("node-step-bar");
      expect(bar).toHaveAttribute("data-tone", "danger");
      expect(
        within(bar).queryByRole("button", { name: "重试本步" }),
      ).toBeNull();
      expect(bar).toHaveTextContent(reason);
      // An abnormal stop never offers the ordinary completion: only continue or force.
      expect(screen.queryByTestId("complete-ready-node")).toBeNull();
      expect(screen.queryByTestId("confirm-initial-turn")).toBeNull();
      expect(screen.getByTestId("continue-current-step")).toBeInTheDocument();
      expect(screen.getByTestId("force-complete-node")).toBeInTheDocument();
    },
  );

  it("keeps an empty automatic retry on the failed step", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("output_missing", false, {
        turnOrigin: "human",
        stopReason: "end_turn",
        parkKind: "abnormal",
        warnings: ["retry_without_result"],
      }),
    );
    const bar = screen.getByTestId("node-step-bar");
    expect(bar).toHaveAttribute("data-tone", "danger");
    expect(bar).toHaveTextContent("自动重试未返回可用结果");
    expect(within(bar).getByRole("button", { name: "重试本步" })).toBeEnabled();
    expect(screen.getByTestId("continue-current-step")).toBeEnabled();
  });

  it("shows non-blocking warnings from a ready turn", () => {
    renderDock("awaiting_input", false, [], undefined, undefined, undefined, {
      ...readyCompletion(),
      warnings: ["empty_output"],
    });

    const bar = screen.getByTestId("node-step-bar");
    expect(bar).toHaveTextContent(
      "本轮没有文本输出；该节点未声明输出契约，仍可完成。",
    );
    expect(bar).toHaveAttribute("data-tone", "ready");
  });

  it("sends a scoped human turn when continuing an incomplete step", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("turn_stopped"),
    );
    const promptSpy = vi.spyOn(client.session, "prompt");

    await userEvent.click(screen.getByTestId("continue-current-step"));

    await waitFor(() => expect(promptSpy).toHaveBeenCalledTimes(1));
    const request = promptSpy.mock.calls[0]![0];
    expect(request.sessionId).toBe(sessionId);
    const text = request.prompt
      .flatMap((block) => (block.type === "text" ? [block.text] : []))
      .join("\n");
    expect(text).toContain("请继续当前步骤");
    expect(text).toContain("已停止");
    expect(text).toContain("不要执行后续节点");
  });

  it.each([
    [
      "forwards picked Skills with the marked text alone",
      " this change",
      "[skill 1: review] this change",
    ],
    [
      "forwards picked Skills with the marked text and the role's content",
      " as @designer",
      [
        "[skill 1: review] as @designer",
        "",
        "以下是用户在本次对话中引用的角色完整信息：",
        "",
        "【角色：designer】",
        "描述：Draws screens",
      ].join("\n"),
    ],
  ])("%s", async (_name, typed, sent) => {
    const state = createFixtureState();
    state.agents = [
      {
        id: "a1",
        namespace: "local",
        name: "designer",
        description: "Draws screens",
      },
    ];
    const client = createTestClient(createFixtureHandlers(state));
    const promptSpy = vi.spyOn(client.session, "prompt");
    const chatStore = createChatStore(client.session);
    chatStore.setState({
      conversations: { [sessionId]: seededConversation(false) },
    });
    // This composer offers no Skill menu; a pick arrives with a draft started in the chat.
    act(() =>
      useWorkspaceSelectionStore
        .getState()
        .selectSession(sessionId, "task-1", "project-1"),
    );
    useComposerInputStore.getState().setInput(sessionId, {
      text: `$review${typed}`,
      images: [],
      doc: {
        type: "doc",
        content: [
          {
            type: "paragraph",
            content: [
              {
                type: "promptToken",
                attrs: {
                  kind: "skill",
                  name: "review",
                  skillId: "local-review",
                },
              },
              { type: "text", text: typed },
            ],
          },
        ],
      },
    });
    const queryClient = createTestQueryClient();
    render(
      <RunNodeSessionChat
        sessionId={sessionId}
        status="awaiting_input"
        interaction={{ runId, nodeId, nodeRunId: "shown-attempt" }}
      />,
      { wrapper: createHookWrapper(client, queryClient, chatStore) },
    );
    const textarea = screen.getByRole("textbox");
    await waitFor(() => expect(textarea).toHaveTextContent(typed.trim()));
    await waitFor(() => expect(queryClient.isFetching()).toBe(0));

    await userEvent.click(textarea);
    await userEvent.keyboard("{Enter}");

    await waitFor(() => expect(promptSpy).toHaveBeenCalledOnce());
    expect(promptSpy.mock.calls[0]![0]).toEqual({
      sessionId,
      messageId: expect.any(String),
      prompt: [{ type: "text", text: sent }],
      recordPrompt: [{ type: "text", text: `$review${typed}` }],
      selectedSkills: [{ skillId: "local-review", name: "review" }],
    });
    useComposerInputStore.getState().reset();
  });

  it("puts the message back when a picked Skill can no longer be used", async () => {
    const { client, chatStore } = renderDock("awaiting_input", false);
    const promptSpy = vi
      .spyOn(client.session, "prompt")
      .mockImplementation(() => {
        throw new RemoteContractError(
          {
            code: "selected_skill_unavailable",
            params: { skillName: "review", position: 1 },
            requestId: "00000000-0000-4000-8000-000000000000",
          },
          null,
        );
      });
    const textarea = screen.getByRole("textbox");

    await userEvent.type(textarea, "use the review skill");
    await userEvent.keyboard("{Enter}");

    await waitFor(() => expect(promptSpy).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(textarea).toHaveTextContent("use the review skill"),
    );
    expect(chatStore.getState().conversations[sessionId]?.isResponding).toBe(
      false,
    );
  });

  it("sends a human turn when continuing a ready step", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      readyCompletion(),
    );
    const promptSpy = vi.spyOn(client.session, "prompt");

    await userEvent.click(screen.getByTestId("continue-chat"));

    await waitFor(() => expect(promptSpy).toHaveBeenCalledTimes(1));
    const request = promptSpy.mock.calls[0]![0];
    const text = request.prompt
      .flatMap((block) => (block.type === "text" ? [block.text] : []))
      .join("\n");
    expect(text).toContain("请继续对话");
    expect(text).toContain("暂时不要结束当前步骤");
  });

  it("requires confirmation before force-completing an abnormal stop", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("turn_refused", false, {
        turnOrigin: "human",
        parkKind: "abnormal",
      }),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    expect(screen.getByTestId("node-step-bar")).toHaveAttribute(
      "data-tone",
      "danger",
    );
    await userEvent.click(screen.getByTestId("force-complete-node"));
    expect(completeSpy).not.toHaveBeenCalled();

    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("仍然完成当前步骤？");
    await userEvent.click(within(dialog).getByTestId("confirm-force-complete"));

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: true,
      }),
    );
  });

  it("disables every step action while the agent is responding", () => {
    renderDock("awaiting_input", true);
    expect(screen.getByTestId("complete-legacy-node")).toBeDisabled();
    expect(screen.getByTestId("continue-current-step")).toBeDisabled();
    expect(screen.getByTestId("force-complete-node")).toBeDisabled();
  });

  it("offers no ordinary completion while blockers remain", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("turn_truncated"),
    );

    expect(screen.queryByTestId("complete-ready-node")).toBeNull();
    expect(screen.queryByTestId("complete-current-node")).toBeNull();
    expect(screen.getByTestId("continue-current-step")).toBeEnabled();
    expect(screen.getByTestId("force-complete-node")).toBeEnabled();
  });

  it("hides the complete button once the node is terminal", () => {
    renderDock(
      "succeeded",
      false,
      [],
      <button type="button">返回阶段摘要</button>,
    );
    expect(screen.queryByTestId("complete-current-node")).toBeNull();
    expect(
      screen.getByRole("button", { name: "返回阶段摘要" }),
    ).toBeInTheDocument();
  });

  it("shows the non-blocking handoff warning when downstream references are pending", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      readyCompletion(),
      ["Review changes"],
      true,
    );
    expect(screen.getByTestId("handoff-pending-warning")).toHaveTextContent(
      "下游引用了交接说明，本轮尚未提交",
    );
    // Completion remains available: the warning is not a blocker.
    expect(screen.getByTestId("complete-ready-node")).toBeInTheDocument();
  });

  it("hides the handoff warning when no downstream reference is pending", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      readyCompletion(),
    );
    expect(screen.queryByTestId("handoff-pending-warning")).toBeNull();
  });

  it("shows task_verdict_failed blocker with continue as the primary action and requires confirmation before force-completing", async () => {
    const { client } = renderDock(
      "task_blocked",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("task_verdict_failed", false),
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    expect(screen.getByTestId("node-step-bar")).toHaveTextContent("任务未达标");
    expect(screen.queryByTestId("complete-current-node")).toBeNull();
    const continueButton = screen.getByTestId("continue-current-step");
    const forceButton = screen.getByTestId("force-complete-node");
    expect(continueButton).toBeEnabled();
    expect(continueButton.className).toContain("bg-primary");
    expect(forceButton.className).not.toContain("bg-primary");

    await userEvent.click(forceButton);
    expect(completeSpy).not.toHaveBeenCalled();

    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("本轮任务判定未通过");
    await userEvent.click(within(dialog).getByTestId("confirm-force-complete"));

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: true,
      }),
    );
  });

  it("renders a read-only view without composer input or completion actions for historical terminal attempts", () => {
    renderDock("succeeded", false, []);
    const textbox = screen.getByRole("textbox");
    expect(textbox).toHaveAttribute("aria-disabled", "true");
    expect(textbox).toHaveAttribute("contenteditable", "false");
    expect(screen.queryByTestId("complete-current-node")).toBeNull();
    expect(screen.queryByTestId("force-complete-node")).toBeNull();
  });

  it("explains transcript load failures separately from parked node state and lets the user retry", async () => {
    let attempts = 0;
    const { chatStore, handlers } = renderDock("awaiting_input", false, []);
    vi.spyOn(handlers, "loadSession").mockImplementation(() => {
      attempts += 1;
      if (attempts === 1) {
        return {
          [Symbol.asyncIterator]: () => ({
            next: () =>
              Promise.reject(
                new Error("对话数据流同步中断，请点击重试重新加载。"),
              ),
          }),
        };
      }
      return (async function* () {
        yield {
          type: "session_update" as const,
          update: {
            sessionUpdate: "agent_message_chunk" as const,
            content: { type: "text" as const, text: "已恢复的首轮结果" },
          },
        };
        yield {
          type: "turn_ended" as const,
          stopReason: "end_turn" as const,
        };
        yield { type: "completed" as const };
      })();
    });

    await act(async () => {
      chatStore.getState().removeConversation(sessionId);
    });

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("对话数据流同步中断，请点击重试重新加载。");
    expect(alert).toHaveTextContent("对话记录加载失败不影响节点当前状态。");

    await userEvent.click(within(alert).getByRole("button", { name: "重试" }));

    expect(await screen.findByText("已恢复的首轮结果")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("keeps a failed follow-up visible without offering to reload the transcript", async () => {
    const { chatStore, handlers } = renderDock("awaiting_input", false);
    const load = vi.spyOn(handlers, "loadSession");
    const error = new Error("发送追问失败");
    vi.spyOn(handlers, "promptSession").mockReturnValue({
      [Symbol.asyncIterator]: () => ({ next: () => Promise.reject(error) }),
    });

    await act(async () => {
      await expect(
        chatStore.getState().sendMessage({
          oraSessionId: sessionId,
          text: "请继续分析",
        }),
      ).rejects.toThrow(error);
    });

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(error.message);
    expect(alert).not.toHaveTextContent("对话记录加载失败不影响节点当前状态。");
    expect(within(alert).queryByRole("button", { name: "重试" })).toBeNull();
    expect(screen.getByText("请继续分析")).toBeInTheDocument();
    expect(load).not.toHaveBeenCalled();
  });

  it("keeps a failed follow-up when an earlier reload scheduled an overflow retry", async () => {
    vi.useFakeTimers();
    try {
      const { chatStore, handlers } = renderDock("awaiting_input", false);
      const initialError = new Error("历史加载失败");
      const overflow = new LocalTransportError(
        "stream_queue_overflow",
        "overflow",
      );
      const sendError = new Error("追问发送失败");
      const load = vi
        .spyOn(handlers, "loadSession")
        .mockReturnValueOnce({
          [Symbol.asyncIterator]: () => ({
            next: () => Promise.reject(initialError),
          }),
        })
        .mockReturnValueOnce({
          [Symbol.asyncIterator]: () => ({
            next: () => Promise.reject(overflow),
          }),
        })
        .mockImplementation(async function* () {
          yield { type: "completed" };
        });
      vi.spyOn(handlers, "promptSession").mockReturnValue({
        [Symbol.asyncIterator]: () => ({
          next: () => Promise.reject(sendError),
        }),
      });

      await act(async () => {
        await expect(
          chatStore.getState().loadSession(sessionId),
        ).rejects.toThrow(initialError);
      });
      await act(async () => {
        within(screen.getByRole("alert"))
          .getByRole("button", { name: "重试" })
          .click();
      });
      expect(load).toHaveBeenCalledTimes(2);
      await act(async () => {
        await expect(
          chatStore
            .getState()
            .sendMessage({ oraSessionId: sessionId, text: "请保留这条追问" }),
        ).rejects.toThrow(sendError);
      });
      await act(() => vi.advanceTimersByTimeAsync(500));

      expect(load).toHaveBeenCalledTimes(2);
      expect(screen.getByText("请保留这条追问")).toBeInTheDocument();
      expect(screen.getByRole("alert")).toHaveTextContent(sendError.message);
    } finally {
      vi.useRealTimers();
    }
  });

  it("automatically recovers from transient stream_queue_overflow with bounded retries", async () => {
    let attempts = 0;
    const { chatStore, handlers } = renderDock("awaiting_input", false, []);
    vi.spyOn(handlers, "loadSession").mockImplementation(() => {
      attempts += 1;
      if (attempts === 1) {
        return {
          [Symbol.asyncIterator]: () => ({
            next: () =>
              Promise.reject(
                new LocalTransportError(
                  "stream_queue_overflow",
                  "transient overflow",
                ),
              ),
          }),
        };
      }
      return (async function* () {
        yield {
          type: "session_update" as const,
          update: {
            sessionUpdate: "agent_message_chunk" as const,
            content: { type: "text" as const, text: "自动恢复后的对话" },
          },
        };
        yield {
          type: "turn_ended" as const,
          stopReason: "end_turn" as const,
        };
        yield { type: "completed" as const };
      })();
    });

    await act(async () => {
      chatStore.getState().removeConversation(sessionId);
    });

    await waitFor(() => {
      expect(screen.getByText("自动恢复后的对话")).toBeInTheDocument();
      expect(attempts).toBe(2);
      expect(screen.queryByRole("alert")).toBeNull();
    });
  });

  it("stops after two overflow retries even when replay restores a loaded transcript", async () => {
    vi.useFakeTimers();
    try {
      const { handlers, unmount } = renderDock("running", false);
      const load = vi
        .spyOn(handlers, "loadSession")
        .mockImplementation(async function* () {
          yield { type: "turn_started", turnId: "replaying" };
          yield {
            type: "session_update",
            update: {
              sessionUpdate: "agent_message_chunk",
              content: { type: "text", text: "partial replay" },
            },
          };
          await new Promise<void>((resolve) => setTimeout(resolve, 20));
          throw new LocalTransportError("stream_queue_overflow", "overflow");
        });
      await act(() => vi.advanceTimersByTimeAsync(280));
      expect(load).toHaveBeenCalledTimes(1);
      await act(() => vi.advanceTimersByTimeAsync(280));
      expect(load).toHaveBeenCalledTimes(2);
      await act(() => vi.advanceTimersByTimeAsync(530));
      expect(load).toHaveBeenCalledTimes(3);
      await act(() => vi.advanceTimersByTimeAsync(2_000));
      expect(load).toHaveBeenCalledTimes(3);
      expect(screen.getByRole("alert")).toBeInTheDocument();
      unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("ignores an overflow that arrives after closing the panel", async () => {
    vi.useFakeTimers();
    try {
      const { chatStore, handlers, unmount } = renderDock(
        "awaiting_input",
        false,
      );
      let rejectLoad!: (error: Error) => void;
      const failure = new Promise<never>((_resolve, reject) => {
        rejectLoad = reject;
      });
      const load = vi.spyOn(handlers, "loadSession").mockReturnValue({
        [Symbol.asyncIterator]: () => ({ next: () => failure }),
      });
      await act(async () => chatStore.getState().removeConversation(sessionId));
      expect(load).toHaveBeenCalledTimes(1);
      unmount();
      await act(async () => {
        rejectLoad(
          new LocalTransportError("stream_queue_overflow", "overflow"),
        );
        await vi.advanceTimersByTimeAsync(2_000);
      });
      expect(load).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("RunNodeSessionChat runtime deliverable checklist", () => {
  const checklistItems = [
    { path: "reports/final.md", mustChange: true, description: "最终报告" },
    { path: "reports/appendix.md" },
  ];
  const checklistCurrent = {
    revision: 2,
    declarationId: "decl-1",
    attemptId: "attempt-1",
    turnKey: { userSeq: 1, endedSeq: 2 },
    declaredAt: 1730000000000,
    digest: "sha256:current",
    items: checklistItems,
  };

  /** Builds a confirmed checklist projection for the card. */
  function confirmedChecklist(): WorkflowNodeDeliverableChecklist {
    return {
      status: "confirmed",
      current: checklistCurrent,
      confirmation: {
        revision: 2,
        digest: "sha256:current",
        by: "human",
        at: 1730000005000,
        items: checklistItems,
      },
      diff: { added: [], removed: [], changed: [], unchanged: true },
    };
  }

  /** Builds an unconfirmed checklist projection with a stale snapshot, diff and observation. */
  function unconfirmedChecklist(): WorkflowNodeDeliverableChecklist {
    return {
      status: "unconfirmed",
      current: checklistCurrent,
      confirmation: {
        revision: 1,
        digest: "sha256:previous",
        by: "human",
        at: 1730000001000,
        items: [
          {
            path: "reports/final.md",
            mustChange: false,
            description: "最终报告",
          },
          { path: "reports/old.md" },
        ],
      },
      observation: {
        revision: 2,
        turnKey: { userSeq: 1, endedSeq: 2 },
        undecidablePaths: ["reports/appendix.md"],
      },
      diff: {
        added: [{ path: "reports/appendix.md" }],
        removed: [{ path: "reports/old.md" }],
        changed: [
          {
            path: "reports/final.md",
            fields: ["mustChange"],
            previous: {
              path: "reports/final.md",
              mustChange: false,
              description: "最终报告",
            },
            current: {
              path: "reports/final.md",
              mustChange: true,
              description: "最终报告",
            },
          },
        ],
        unchanged: false,
      },
    };
  }

  /** The parked agent-policy completion these checklist cards sit beside. */
  function parkedCompletion() {
    return blockedCompletion("agent_signal_pending", false, {
      awaitsAgentSignal: true,
      completionPolicy: "agent",
    });
  }

  /**
   * The agent reported completion and its signal waits for the user: the turn itself ended
   * normally, so no copy may call it a user stop or an abnormal end.
   */
  function agentReportedCompletion() {
    return blockedCompletion("agent_confirmation_pending", false, {
      turnOrigin: "human",
      stopCause: null,
      parkKind: "awaiting_user",
      completionPolicy: "agent",
      agentSignal: {
        signalId: "sig-1",
        requestedAt: 10,
        turnKey: { userSeq: 1, endedSeq: 2 },
      },
      requiresAgentConfirmation: true,
      awaitsAgentSignal: false,
    });
  }

  /** The text blocks of the first prompt the continue action sent to the agent. */
  function sentText(promptSpy: { mock: { calls: unknown[][] } }): string {
    const request = promptSpy.mock.calls[0]![0] as {
      prompt: { type: string; text?: string }[];
    };
    return request.prompt
      .flatMap((block) => (block.type === "text" ? [block.text ?? ""] : []))
      .join("\n");
  }

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("offers continue and force for a missing checklist without offering an ordinary completion", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      parkedCompletion(),
      undefined,
      undefined,
      { enabled: true },
    );

    const bar = screen.getByTestId("node-step-bar");
    expect(bar).toHaveAttribute("data-tone", "waiting");
    expect(bar).toHaveTextContent("尚未声明交付物清单");
    expect(screen.getByTestId("continue-current-step")).toHaveTextContent(
      "继续当前步骤",
    );
    expect(screen.getByTestId("force-complete-node")).toBeInTheDocument();
    expect(screen.queryByTestId("confirm-agent-completion")).toBeNull();
    expect(screen.queryByTestId("confirm-initial-turn")).toBeNull();
    expect(screen.queryByTestId("complete-ready-node")).toBeNull();
    expect(screen.queryByTestId("confirm-deliverable-checklist")).toBeNull();
    const block = screen.getByTestId("deliverable-checklist");
    expect(block).toHaveAttribute("data-status", "missing");
    expect(
      within(block).getByText(
        "等待 Agent 在当前或后续回合声明交付物清单；也可以继续当前步骤或强制完成。",
      ),
    ).toBeInTheDocument();
  });

  it("offers continue and force for a corrupt checklist", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      parkedCompletion(),
      undefined,
      undefined,
      { enabled: true, state: { status: "invalid" } },
    );

    const bar = screen.getByTestId("node-step-bar");
    expect(bar).toHaveAttribute("data-tone", "danger");
    expect(bar).toHaveTextContent("交付物清单无法解析");
    expect(screen.getByTestId("continue-current-step")).toBeInTheDocument();
    expect(screen.getByTestId("force-complete-node")).toBeInTheDocument();
    expect(screen.queryByTestId("confirm-agent-completion")).toBeNull();
    expect(screen.queryByTestId("complete-ready-node")).toBeNull();
    const block = screen.getByTestId("deliverable-checklist");
    expect(block).toHaveAttribute("data-status", "invalid");
    expect(within(block).getByRole("alert")).toHaveTextContent(
      "已保存的清单数据无法解析，按未声明处理；Agent 需重新声明。",
    );
  });

  it("shows the checklist content, diff and undecidable items before confirmation", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      parkedCompletion(),
      undefined,
      undefined,
      { enabled: true, state: unconfirmedChecklist() },
    );

    const bar = screen.getByTestId("node-step-bar");
    expect(bar).toHaveAttribute("data-tone", "waiting");
    expect(bar).toHaveTextContent("交付物清单等待你的确认");
    expect(
      screen.getByTestId("confirm-deliverable-checklist"),
    ).toHaveTextContent("确认清单");
    expect(screen.getByTestId("force-complete-node")).toBeInTheDocument();
    expect(screen.queryByTestId("confirm-agent-completion")).toBeNull();
    expect(screen.queryByTestId("complete-ready-node")).toBeNull();

    const block = screen.getByTestId("deliverable-checklist");
    expect(block).toHaveTextContent("交付物清单");
    expect(block).toHaveTextContent("待确认");
    expect(block).toHaveTextContent("第 2 次声明");
    expect(block).toHaveTextContent(
      "当前清单已修订，之前的确认已失效，请重新确认。",
    );
    const finalItem = within(block).getByTestId(
      "deliverable-checklist-item-reports/final.md",
    );
    expect(finalItem).toHaveTextContent("reports/final.md");
    expect(finalItem).toHaveTextContent("最终报告");
    expect(finalItem).toHaveTextContent("必须变更");
    expect(finalItem).toHaveAttribute("data-undecidable", "false");
    const appendixItem = within(block).getByTestId(
      "deliverable-checklist-item-reports/appendix.md",
    );
    expect(appendixItem).toHaveAttribute("data-undecidable", "true");
    expect(appendixItem).toHaveTextContent("无法验证是否变更（基线不可判定）");
    const diff = within(block).getByTestId("deliverable-checklist-diff");
    expect(diff).toHaveTextContent("新增：reports/appendix.md");
    expect(diff).toHaveTextContent("移除：reports/old.md");
    expect(diff).toHaveTextContent("变更：reports/final.md（必须变更）");
    const source = within(block).getByTestId("deliverable-checklist-source");
    expect(source).toHaveTextContent("声明来源");
    expect(source).toHaveTextContent("decl-1");
    expect(source).toHaveTextContent("attempt-1");
    expect(source).toHaveTextContent("sha256:current");
  });

  it("confirms the current revision and digest, then refreshes the run projection", async () => {
    const { client, queryClient } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      parkedCompletion(),
      undefined,
      undefined,
      { enabled: true, state: unconfirmedChecklist() },
    );
    const confirmSpy = vi.spyOn(client.workflowRun, "confirmChecklist");
    const invalidateSpy = vi.spyOn(queryClient, "invalidateQueries");

    await userEvent.click(screen.getByTestId("confirm-deliverable-checklist"));

    await waitFor(() =>
      expect(confirmSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        revision: 2,
        digest: "sha256:current",
      }),
    );
    await waitFor(() =>
      expect(invalidateSpy).toHaveBeenCalledWith({
        queryKey: workflowRunKeys.detail(runId),
      }),
    );
  });

  it("reports a changed checklist and refreshes the run when confirmation is stale", async () => {
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    const { handlers, queryClient } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      parkedCompletion(),
      undefined,
      undefined,
      { enabled: true, state: unconfirmedChecklist() },
    );
    handlers.confirmWorkflowNodeChecklist = async () => {
      throw new RemoteContractError(
        {
          code: "workflow_node_checklist_changed",
          params: {
            nodeId,
            expectedRevision: 2,
            expectedDigest: "sha256:current",
            actualRevision: 3,
            actualDigest: "sha256:next",
          },
          requestId: "550e8400-e29b-41d4-a716-446655440042",
        },
        null,
      );
    };
    const invalidateSpy = vi.spyOn(queryClient, "invalidateQueries");

    await userEvent.click(screen.getByTestId("confirm-deliverable-checklist"));

    await waitFor(() =>
      expect(errorToast).toHaveBeenCalledWith(
        "交付物清单已变化，请刷新运行后重新确认。",
        { description: undefined, action: undefined },
      ),
    );
    await waitFor(() =>
      expect(invalidateSpy).toHaveBeenCalledWith({
        queryKey: workflowRunKeys.detail(runId),
      }),
    );
  });

  it("restores the agent confirmation branch and the ready completion once confirmed", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("agent_confirmation_pending", false, {
        requiresAgentConfirmation: true,
        completionPolicy: "agent",
        agentSignal: {
          signalId: "sig-1",
          requestedAt: 10,
          turnKey: { userSeq: 1, endedSeq: 2 },
        },
      }),
      undefined,
      undefined,
      { enabled: true, state: confirmedChecklist() },
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    expect(screen.getByTestId("node-step-bar")).toHaveTextContent(
      "智能体已标记完成，等待你的确认",
    );
    expect(screen.queryByTestId("confirm-deliverable-checklist")).toBeNull();
    expect(screen.getByTestId("deliverable-checklist")).toHaveAttribute(
      "data-status",
      "confirmed",
    );
    await userEvent.click(screen.getByTestId("confirm-agent-completion"));
    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: false,
        confirmAgentCompletion: { signalId: "sig-1" },
      }),
    );
  });

  it("keeps the ordinary completion available for a confirmed ready step", () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      readyCompletion(),
      undefined,
      undefined,
      { enabled: true, state: confirmedChecklist() },
    );

    expect(screen.getByTestId("node-step-bar")).toHaveTextContent(
      "本轮已完成，可以完成本步骤",
    );
    expect(screen.getByTestId("complete-ready-node")).toBeEnabled();
    expect(screen.getByTestId("deliverable-checklist")).toHaveAttribute(
      "data-status",
      "confirmed",
    );
  });

  it("explains the live-check consequence when forcing a confirmed checklist", async () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      parkedCompletion(),
      undefined,
      undefined,
      { enabled: true, state: confirmedChecklist() },
    );

    await userEvent.click(screen.getByTestId("force-complete-node"));
    const dialog = await screen.findByRole("alertdialog");
    expect(
      within(dialog).getByTestId("force-confirmed-checklist-consequence"),
    ).toHaveTextContent(
      "仍然完成时仍会现场检查当前已确认的清单；若强制完成覆盖了阻断项，运行记录会记下实际覆盖的原因。清单的确认状态保持不变。",
    );
    expect(dialog).not.toHaveTextContent("跳过");
    expect(
      within(dialog).queryByTestId("force-checklist-consequence"),
    ).toBeNull();
  });

  it("switches to continue, force and a retry when a confirmed checklist refuses completion", async () => {
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    const onNodeCompleted = vi.fn();
    const { client, handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      onNodeCompleted,
      undefined,
      readyCompletion(),
      undefined,
      undefined,
      { enabled: true, state: confirmedChecklist() },
    );
    handlers.completeWorkflowNode = async () => {
      throw new RemoteContractError(
        {
          code: "workflow_node_incomplete",
          params: {
            nodeId,
            blockers: [
              {
                kind: "checklist_item_missing",
                params: { path: "reports/final.md" },
              },
              {
                kind: "checklist_item_unchanged",
                params: { path: "reports/old.md" },
              },
            ],
          },
          requestId: "550e8400-e29b-41d4-a716-446655440043",
        },
        null,
      );
    };

    await userEvent.click(screen.getByTestId("complete-ready-node"));

    await waitFor(() =>
      expect(screen.getByTestId("node-step-bar")).toHaveTextContent(
        "清单项未通过完成检查",
      ),
    );
    expect(screen.getByText("上次完成被拒绝")).toBeInTheDocument();
    expect(
      screen.getByText("运行时交付物清单：缺少 reports/final.md。"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("continue-current-step")).toBeInTheDocument();
    expect(screen.getByTestId("force-complete-node")).toBeInTheDocument();
    const retry = screen.getByTestId("retry-complete-node");
    expect(retry).toHaveTextContent("重新完成");
    expect(screen.queryByTestId("complete-ready-node")).toBeNull();

    // The force dialog names the checklist blocker it overrides and the audit it records.
    await userEvent.click(screen.getByTestId("force-complete-node"));
    const dialog = await screen.findByRole("alertdialog");
    const consequence = within(dialog).getByTestId(
      "force-checklist-consequence",
    );
    expect(consequence).toHaveTextContent(
      "仍然完成将覆盖清单检查（运行时交付物清单：缺少 reports/final.md；运行时交付物清单：reports/old.md 与节点开始时的基线相同。），并在运行记录中留下强制完成审计；这不会把清单标记为已确认。",
    );
    expect(consequence).not.toHaveTextContent("。；");
    expect(
      within(dialog).queryByTestId("force-confirmed-checklist-consequence"),
    ).toBeNull();
    await userEvent.click(within(dialog).getByRole("button", { name: "取消" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());

    // Fixing the workspace and retrying sends the ordinary completion again.
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");
    handlers.completeWorkflowNode = async () => ({
      run: {
        id: runId,
        workspaceId: "workspace-1",
        workflowId: "workflow-1",
        snapshotId: "snapshot-1",
        name: "Run 1",
        status: "running" as const,
        state: null,
        input: null,
        output: null,
        error: null,
        payload: null,
        startedAt: 1n,
        finishedAt: null,
        createdAt: 1n,
        updatedAt: 2n,
      },
    });
    await userEvent.click(retry);

    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: false,
      }),
    );
    await waitFor(() => expect(onNodeCompleted).toHaveBeenCalledWith(nodeId));
    errorToast.mockRestore();
  });

  it("drops a refused checklist once the next completion request returns another result", async () => {
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    const { handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      readyCompletion(),
      undefined,
      undefined,
      { enabled: true, state: confirmedChecklist() },
    );
    handlers.completeWorkflowNode = async () => {
      throw new RemoteContractError(
        {
          code: "workflow_node_incomplete",
          params: {
            nodeId,
            blockers: [
              {
                kind: "checklist_item_missing",
                params: { path: "reports/final.md" },
              },
            ],
          },
          requestId: "550e8400-e29b-41d4-a716-446655440046",
        },
        null,
      );
    };
    await userEvent.click(screen.getByTestId("complete-ready-node"));
    await waitFor(() =>
      expect(screen.getByText("上次完成被拒绝")).toBeInTheDocument(),
    );

    // The retried request fails in transit: it superseded the refusal, so the card stops
    // explaining the old rejection and returns to the branch the snapshot itself describes.
    handlers.completeWorkflowNode = async () => {
      throw new LocalTransportError("stream_queue_overflow", "overflow");
    };
    await userEvent.click(screen.getByTestId("retry-complete-node"));

    await waitFor(() =>
      expect(screen.queryByText("上次完成被拒绝")).toBeNull(),
    );
    expect(screen.getByTestId("node-step-bar")).toHaveTextContent(
      "本轮已完成，可以完成本步骤",
    );
    expect(screen.queryByTestId("retry-complete-node")).toBeNull();
    errorToast.mockRestore();
  });

  it("drops an old checklist refusal when the checklist revision or confirmation state changes", async () => {
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    const { handlers, rerenderDock } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      readyCompletion(),
      undefined,
      undefined,
      { enabled: true, state: confirmedChecklist() },
    );
    handlers.completeWorkflowNode = async () => {
      throw new RemoteContractError(
        {
          code: "workflow_node_incomplete",
          params: {
            nodeId,
            blockers: [
              {
                kind: "checklist_item_unchanged",
                params: { path: "reports/final.md" },
              },
            ],
          },
          requestId: "550e8400-e29b-41d4-a716-446655440044",
        },
        null,
      );
    };

    await userEvent.click(screen.getByTestId("complete-ready-node"));
    await waitFor(() =>
      expect(screen.getByText("上次完成被拒绝")).toBeInTheDocument(),
    );

    // A new agent revision returns the card to the unconfirmed branch and clears the old refusal.
    rerenderDock({
      completion: parkedCompletion(),
      checklistEnabled: true,
      checklist: {
        status: "unconfirmed",
        current: { ...checklistCurrent, revision: 3, digest: "sha256:next" },
      },
    });

    expect(screen.getByTestId("node-step-bar")).toHaveTextContent(
      "交付物清单等待你的确认",
    );
    expect(screen.queryByText("上次完成被拒绝")).toBeNull();
    expect(
      screen.getByTestId("confirm-deliverable-checklist"),
    ).toHaveTextContent("确认清单");
    errorToast.mockRestore();
  });

  it("keeps abnormal parks first and still lets the user confirm the checklist inline", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("turn_refused", false, {
        turnOrigin: "human",
        parkKind: "abnormal",
      }),
      undefined,
      undefined,
      { enabled: true, state: unconfirmedChecklist() },
    );
    const confirmSpy = vi.spyOn(client.workflowRun, "confirmChecklist");

    expect(screen.getByTestId("node-step-bar")).toHaveAttribute(
      "data-tone",
      "danger",
    );
    expect(screen.getByTestId("continue-current-step")).toBeInTheDocument();
    expect(screen.getByTestId("force-complete-node")).toBeInTheDocument();
    expect(screen.queryByTestId("complete-ready-node")).toBeNull();
    const inlineConfirm = within(
      screen.getByTestId("deliverable-checklist"),
    ).getByTestId("confirm-deliverable-checklist");
    await userEvent.click(inlineConfirm);
    await waitFor(() =>
      expect(confirmSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        revision: 2,
        digest: "sha256:current",
      }),
    );
  });

  it("asks the agent to declare the checklist when continuing a normally ended turn", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      agentReportedCompletion(),
      undefined,
      undefined,
      { enabled: true },
    );
    const promptSpy = vi.spyOn(client.session, "prompt");

    expect(screen.getByTestId("node-step-bar")).toHaveTextContent(
      "尚未声明交付物清单",
    );
    await userEvent.click(screen.getByTestId("continue-current-step"));

    await waitFor(() => expect(promptSpy).toHaveBeenCalledTimes(1));
    const text = sentText(promptSpy);
    expect(text).toContain("本步骤启用了运行时交付物清单");
    expect(text).toContain("声明本步骤的交付物清单");
    expect(text).not.toContain("我主动停止");
    expect(text).not.toContain("没有正常结束");
    expect(text).not.toContain("上一轮已正常结束");
    expect(text).not.toContain("workflowRun.");
  });

  it("describes the user stop without calling the turn normally ended when the checklist is missing", async () => {
    // The checklist copy comes first whatever ended the turn, so it must not claim the turn
    // ended normally: this one was stopped by the user.
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      blockedCompletion("turn_stopped", false, {
        turnOrigin: "human",
        stopCause: "user_stopped",
        parkKind: "awaiting_user",
      }),
      undefined,
      undefined,
      { enabled: true },
    );
    const promptSpy = vi.spyOn(client.session, "prompt");

    expect(screen.getByTestId("node-step-bar")).toHaveTextContent(
      "尚未声明交付物清单",
    );
    await userEvent.click(screen.getByTestId("continue-current-step"));

    await waitFor(() => expect(promptSpy).toHaveBeenCalledTimes(1));
    const text = sentText(promptSpy);
    expect(text).toContain("本步骤启用了运行时交付物清单");
    expect(text).not.toContain("上一轮已正常结束");
    expect(text).not.toContain("没有正常结束");
    expect(text).not.toContain("workflowRun.");
  });

  it("tells an agent that already reported completion to keep working when continuing a plain node", async () => {
    // No checklist here: the park is the agent's accepted-but-unconfirmed signal. The generic
    // blocker text has no translation for it, so the instruction must describe the state instead
    // of naming the user's stop or leaking the key.
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      agentReportedCompletion(),
    );
    const promptSpy = vi.spyOn(client.session, "prompt");

    expect(screen.getByTestId("node-step-bar")).toHaveTextContent(
      "智能体已标记完成，等待你的确认",
    );
    await userEvent.click(screen.getByTestId("continue-current-step"));

    await waitFor(() => expect(promptSpy).toHaveBeenCalledTimes(1));
    const text = sentText(promptSpy);
    expect(text).toContain("你已上报完成，但我还没有确认");
    expect(text).toContain("只完成本步骤");
    expect(text).not.toContain("我主动停止");
    expect(text).not.toContain("没有正常结束");
    expect(text).not.toContain("workflowRun.");
  });

  it("asks for the completion report when continuing while the agent signal is pending", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      parkedCompletion(),
    );
    const promptSpy = vi.spyOn(client.session, "prompt");

    expect(screen.getByTestId("node-step-bar")).toHaveTextContent(
      "智能体还没标记完成",
    );
    await userEvent.click(screen.getByTestId("continue-current-step"));

    await waitFor(() => expect(promptSpy).toHaveBeenCalledTimes(1));
    const text = sentText(promptSpy);
    expect(text).toContain("还没有收到你对本步骤的完成上报");
    expect(text).toContain("只完成本步骤");
    expect(text).not.toContain("我主动停止");
    expect(text).not.toContain("没有正常结束");
    expect(text).not.toContain("workflowRun.");
  });

  it("carries the refused checklist items when continuing after a rejected completion", async () => {
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    const { client, handlers } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      agentReportedCompletion(),
      undefined,
      undefined,
      { enabled: true, state: confirmedChecklist() },
    );
    handlers.completeWorkflowNode = async () => {
      throw new RemoteContractError(
        {
          code: "workflow_node_incomplete",
          params: {
            nodeId,
            blockers: [
              {
                kind: "checklist_item_missing",
                params: { path: "reports/final.md" },
              },
            ],
          },
          requestId: "550e8400-e29b-41d4-a716-446655440045",
        },
        null,
      );
    };
    const promptSpy = vi.spyOn(client.session, "prompt");

    await userEvent.click(screen.getByTestId("confirm-agent-completion"));
    await waitFor(() =>
      expect(screen.getByTestId("node-step-bar")).toHaveTextContent(
        "清单项未通过完成检查",
      ),
    );
    await userEvent.click(screen.getByTestId("continue-current-step"));

    await waitFor(() => expect(promptSpy).toHaveBeenCalledTimes(1));
    const request = promptSpy.mock.calls[0]![0];
    const text = request.prompt
      .flatMap((block) => (block.type === "text" ? [block.text] : []))
      .join("\n");
    expect(text).toContain("上一次完成被拒绝");
    expect(text).toContain("运行时交付物清单：缺少 reports/final.md");
    expect(text).not.toContain("我主动停止");
    expect(text).not.toContain("没有正常结束");
    errorToast.mockRestore();
  });

  it("describes only the checklist consequence when forcing a normally ended turn", async () => {
    renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      agentReportedCompletion(),
      undefined,
      undefined,
      { enabled: true, state: unconfirmedChecklist() },
    );

    await userEvent.click(screen.getByTestId("force-complete-node"));
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent(
      "本轮已正常结束，智能体也已上报完成；当前只有清单检查阻止完成。",
    );
    expect(
      within(dialog).getByTestId("force-checklist-consequence"),
    ).toHaveTextContent("运行时交付物清单：当前修订尚未确认");
    expect(dialog).not.toHaveTextContent("主动停止");
    expect(dialog).not.toHaveTextContent("没有正常结束");
  });

  it("explains the overridden checklist blockers in the force dialog", async () => {
    const { client } = renderDock(
      "awaiting_input",
      false,
      [],
      undefined,
      undefined,
      undefined,
      parkedCompletion(),
      undefined,
      undefined,
      { enabled: true, state: unconfirmedChecklist() },
    );
    const completeSpy = vi.spyOn(client.workflowRun, "completeNode");

    await userEvent.click(screen.getByTestId("force-complete-node"));
    const dialog = await screen.findByRole("alertdialog");
    expect(
      within(dialog).getByTestId("force-checklist-consequence"),
    ).toHaveTextContent(
      "仍然完成将覆盖清单检查（运行时交付物清单：当前修订尚未确认。），并在运行记录中留下强制完成审计；这不会把清单标记为已确认。",
    );
    expect(
      within(dialog).queryByTestId("force-confirmed-checklist-consequence"),
    ).toBeNull();
    await userEvent.click(within(dialog).getByTestId("confirm-force-complete"));
    await waitFor(() =>
      expect(completeSpy).toHaveBeenCalledWith({
        runId,
        nodeId,
        nodeRunId: "shown-attempt",
        force: true,
      }),
    );
  });
});

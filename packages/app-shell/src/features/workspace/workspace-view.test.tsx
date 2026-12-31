import { managedChatKey } from "../../state/hooks/use-managed-chats";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createChatStore } from "@ora/chat";
import {
  RemoteContractError,
  type ContractsClient,
  type ManagedChatInfo,
  type PromptSessionRequest,
  type SwitchSessionAgentRequest,
  type DiscoverAgentResponse,
  type StartSessionRequest,
} from "@ora/contracts";
import { TooltipProvider } from "@ora/ui";
import { PlatformProvider } from "../../platform";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppI18nProvider } from "../../i18n/i18n";
import { useSessionSetupStore } from "../chat/session-setup";
import { appI18n } from "../../i18n/i18n-instance";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createStubPlatform } from "../../test/stub-platform";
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
import { createSkillMemory, skillHandlers } from "../../test/memory/skills";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import { usePendingAgentStore } from "../../state/stores/pending-agent-store";
import { useAgentModelPreferenceStore } from "../../state/stores/agent-model-preference-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import {
  useDraftSessionsStore,
  persistManagedIntent,
  SESSION_DRAFTS_STORAGE_KEY,
} from "../../state/stores/draft-sessions-store";
import { useComposerInputStore } from "../../state/stores/composer-input-store";
import { useUiStore } from "../../state/stores/ui-store";
import { startSessionDraft } from "../../state/session-drafts";
import {
  DEFAULT_SETTINGS,
  useSettingsStore,
} from "../../state/stores/settings-store";
import { WorkspaceView } from "./workspace-view";
import { WorkspaceSidebar } from "./workspace-sidebar";
import { useWorkflowEditorStore } from "../workflow-editor/workflow-editor-store";
import { directChatTitle } from "./workspace-view-utils";
import { AGENT_REF } from "../../test/agent-identity";
import { useDefaultAgentAdoption } from "../../state/hooks/use-default-agent-adoption";

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return {
    ...createWorkspaceMemory(),
    ...createSessionMemory(),
    ...createAgentRuntimeMemory(),
    ...createPluginMemory(),
    ...createAgentMemory(),
    ...createSkillMemory(),
    ...createWorkflowMemory(),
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
    ...agentHandlers(state),
    ...skillHandlers(state),
    ...workflowHandlers(state),
  };
}

function composerText(element: HTMLElement): string {
  return element.dataset.composerText ?? "";
}

/** Flushes conversation hydrate / chip-inject microtasks scheduled from effects. */
async function flushComposerEffects(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

beforeEach(() => {
  localStorage.removeItem("ora.chat-target.v2");
  useWorkspaceSelectionStore.getState().clearSelection();
  useDraftSessionsStore.getState().clear();
  useComposerInputStore.getState().reset();
  useSessionSetupStore.setState({ setups: {} });
  useUiStore.setState({ workflowEditorOpen: false });
  useWorkflowEditorStore.setState({
    selectedWorkflowId: null,
    managerError: null,
    actions: null,
    renderRecovery: { status: "ready", revision: 0 },
  });
  // Outlives a render on purpose — remembering one CLI's models across chat
  // surfaces is the point of the store — so each test has to start from a CLI
  // nothing has handshaken, or an earlier test's list would answer for it.
  // Agent picks outlive a render, so a test that leaves one recorded would hand
  // the next one a surface already pointing somewhere it never chose.
  usePendingAgentStore.setState({ selections: {}, switches: {}, models: {} });
  // Remembered per agent and persisted, so a preference one test records would
  // otherwise decide which model the next test's first send starts on.
  useAgentModelPreferenceStore.setState({ models: {} });
  useSettingsStore.setState({
    settings: { ...DEFAULT_SETTINGS, agentCli: AGENT_REF.opencode },
  });
});

describe("WorkspaceView", () => {
  it("reloads a selected running session after the in-memory chat store is recreated", async () => {
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Refresh history",
      },
    ];
    state.sessions = [
      {
        id: "s1",
        workspaceId: "workspace-t1",
        agentRef: AGENT_REF.opencode,
        status: "running",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const load = vi.fn(async function* () {
      yield { type: "completed" as const };
    });
    clientHandlers.loadSession = load;
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await waitFor(() => expect(load).toHaveBeenCalledOnce());
    await waitFor(() =>
      expect(chatStore.getState().conversations.s1?.isLoaded).toBe(true),
    );
  });

  it("shows reported usage in the conversation header but hides reload and waiting states", async () => {
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Usage header",
      },
    ];
    state.sessions = [
      {
        id: "s1",
        workspaceId: "workspace-t1",
        agentRef: AGENT_REF.opencode,
        status: "running",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    clientHandlers.loadSession = vi.fn(async function* () {
      yield { type: "completed" as const };
    });
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await waitFor(() =>
      expect(chatStore.getState().conversations.s1?.isLoaded).toBe(true),
    );
    expect(
      screen.queryByRole("button", {
        name: /Usage data is not saved|用量数据不会随历史记录保存/,
      }),
    ).not.toBeInTheDocument();

    act(() => {
      chatStore.setState((current) => {
        const conversation = current.conversations.s1;
        if (!conversation) throw new Error("expected loaded conversation");
        return {
          conversations: {
            ...current.conversations,
            s1: {
              ...conversation,
              usage: {
                context: { status: "awaiting_report" },
                lastTurnTokens: { status: "awaiting_completion" },
              },
            },
          },
        };
      });
    });
    expect(
      screen.queryByRole("button", {
        name: /Waiting for the agent to report usage|正在等待 Agent 上报用量/,
      }),
    ).not.toBeInTheDocument();

    act(() => {
      chatStore.setState((current) => {
        const conversation = current.conversations.s1;
        if (!conversation) throw new Error("expected loaded conversation");
        return {
          conversations: {
            ...current.conversations,
            s1: {
              ...conversation,
              usage: {
                context: {
                  status: "reported",
                  snapshot: {
                    usedTokens: 34_000,
                    sizeTokens: 100_000,
                    receivedAt: Date.now(),
                  },
                },
                lastTurnTokens: { status: "none" },
              },
            },
          },
        };
      });
    });

    const usageButton = screen.getByRole("button", {
      name: /Context 34%|上下文 34%/,
    });
    const locationActions = screen.getByRole("group", {
      name: /Open location|打开位置/,
    });
    const header = locationActions.parentElement;
    expect(header).not.toBeNull();
    expect(header).toContainElement(usageButton);
    expect(
      usageButton.compareDocumentPosition(locationActions) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it("shows the Changes button for a selected task's review panel", async () => {
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Worktree task",
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectTask("t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const toolbar = await screen.findByRole("group", {
      name: /工作区审查面板|Workspace review panels/,
    });
    expect(
      within(toolbar).getByRole("button", { name: /^变更$|^Changes$/ }),
    ).toBeInTheDocument();
  });

  it("shows the Changes button for a selected project with no task open", async () => {
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const toolbar = await screen.findByRole("group", {
      name: /工作区审查面板|Workspace review panels/,
    });
    expect(
      within(toolbar).getByRole("button", { name: /^变更$|^Changes$/ }),
    ).toBeInTheDocument();
  });

  it("warns when loaded history contains records whose positions are unknown", async () => {
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Damaged history",
      },
    ];
    state.sessions = [
      {
        id: "s1",
        workspaceId: "workspace-t1",
        agentRef: AGENT_REF.opencode,
        status: "running",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    clientHandlers.loadSession = async function* () {
      yield {
        type: "history_notice" as const,
        notice: { type: "unreadable_records" as const, count: 2 },
      };
      yield { type: "completed" as const };
    };
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const banner = await screen.findByRole("alert");
    expect(banner).toHaveTextContent(
      /有 2 条历史记录无法读取|2 history records could not be read/,
    );
    expect(within(banner).queryByRole("button")).toBeNull();
    expect(await screen.findByRole("textbox")).toBeEnabled();
  });

  it("does not load history for a newly initialized session", async () => {
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-p1",
        title: "Direct chat",
      },
    ];
    state.sessions = [
      {
        id: "s1",
        workspaceId: "workspace-p1",
        agentRef: AGENT_REF.opencode,
        status: "running",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const load = vi.fn(async function* () {
      yield { type: "completed" as const };
    });
    clientHandlers.loadSession = load;
    const chatStore = createChatStore(client.session);
    chatStore.getState().initializeSession("s1");
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await waitFor(() =>
      expect(chatStore.getState().conversations.s1?.isLoaded).toBe(true),
    );
    expect(load).not.toHaveBeenCalled();
  });

  it("keeps one draft and its input across project selection and removal", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Sample code" }];
    const client = createTestClient(createFixtureHandlers(state));
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );
    const input = await screen.findByRole("textbox");
    await user.type(input, "keep this message");
    const id = useWorkspaceSelectionStore.getState().selection.draftId;
    await user.click(
      screen.getByRole("button", { name: /打开快捷操作|Open quick actions/ }),
    );
    await user.click(
      await screen.findByText(/选择项目或工作树|Choose a project or worktree/),
    );
    await user.click(
      await screen.findByRole("option", { name: /Sample code/ }),
    );
    await waitFor(() =>
      expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
        draftId: id,
        projectId: "p1",
      }),
    );
    expect(composerText(input)).toBe("keep this message");
    await user.click(
      screen.getByRole("button", { name: /移除项目|Remove project/ }),
    );
    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      draftId: id,
      projectId: null,
    });
    expect(composerText(input)).toBe("keep this message");
  });

  it.each([true, false])(
    "finishes managed start in the background without deleting it or moving focus (auto=%s)",
    async (automatic) => {
      const user = userEvent.setup();
      const state = createFixtureState();
      const base = createFixtureHandlers(state);
      const start = createTestClient(base);
      const chats: ManagedChatInfo[] = [];
      let release!: () => void;
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      const prompts: string[] = [];
      const intents: (string | undefined)[] = [];
      const starts: string[] = [];
      const grants = vi.fn(async () => ({}));
      const remove = vi.fn();
      const client = createTestClient({
        ...base,
        listManaged: async () => ({
          autoAllowSessionIds: [],
          chats: [...chats],
          permissions: [],
        }),
        setManagedAutoAllow: grants,
        startManaged: async ({ intentId, agentRef, model }) => {
          starts.push(intentId);
          await gate;
          const response = await start.session.start({
            workspaceId: "managed",
            agentRef,
            model,
          });
          chats.push({
            workspaceId: "managed",
            intentId,
            relativePath: "opaque",
            sessionId: response.session.id,
            delivery: "created",
            createdAt: 1,
            updatedAt: 1,
            path: "/managed",
            state: "available",
            identity: "inode",
            size: null,
          });
          return response;
        },
        promptSession: async function* (request) {
          prompts.push(request.sessionId);
          intents.push(request.managedIntentId);
          yield* start.session.prompt(request);
        },
        deleteSession: remove,
      });
      const Wrapper = createHookWrapper(
        client,
        createTestQueryClient(),
        createChatStore(client.session),
      );
      render(
        <Wrapper>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <TooltipProvider>
                <WorkspaceView userName="Eric" />
              </TooltipProvider>
            </PlatformProvider>
          </AppI18nProvider>
        </Wrapper>,
      );
      const input = await screen.findByRole("textbox");
      if (automatic) {
        await user.click(
          screen.getByRole("button", { name: /权限模式|Permission mode/ }),
        );
        await user.click(
          await screen.findByText(
            /本次会话自动允许|Auto-allow for this version/,
          ),
        );
      }
      await user.type(input, "background");
      const id = useWorkspaceSelectionStore.getState().selection.draftId;
      await user.click(
        screen.getByRole("button", { name: /发送消息|Send message/ }),
      );
      await waitFor(() => expect(starts).toEqual([id]));
      let second: string;
      act(() => {
        second = startSessionDraft({ projectId: null, taskId: null });
      });
      await act(async () => release());
      await waitFor(() => expect(prompts).toEqual(["s1"]));
      expect(remove).not.toHaveBeenCalled();
      expect(intents).toEqual([id]);
      if (automatic)
        expect(grants).toHaveBeenCalledWith(
          {
            expectedAgentRef: AGENT_REF.opencode,
            expectedIdentity: "inode",
            enabled: true,
            sessionId: "s1",
          },
          undefined,
        );
      else expect(grants).not.toHaveBeenCalled();
      expect(screen.getByText(/每次询问|Ask every time/)).toBeInTheDocument();
      expect(useWorkspaceSelectionStore.getState().selection.draftId).toBe(
        second!,
      );
    },
  );

  it.each([
    "matching",
    "retry",
    "retry after restart",
    "retry then unknown",
    "retry then unknown after refresh",
    "mismatch",
    "restart",
    "stopped",
    "default",
    "mode only",
    "load failed",
    "reconnect",
    "config pending",
  ])(
    "requires an explicit real model after a managed model mismatch (%s)",
    async (scenario) => {
      const user = userEvent.setup();
      const state = createFixtureState();
      state.configOptions = [
        {
          id: "model",
          name: "Model",
          category: "model",
          type: "select",
          currentValue: "B",
          options: [
            { value: "B", name: "Real model B" },
            ...(scenario === "config pending"
              ? [{ value: "C", name: "Real model C" }]
              : []),
          ],
        },
      ];
      const retry = scenario.startsWith("retry");
      const initial = scenario === "matching" || retry ? "B" : "A";
      const noModels = ["default", "mode only", "load failed"].includes(
        scenario,
      );
      if (noModels)
        state.configOptions =
          scenario === "mode only"
            ? [
                {
                  id: "mode",
                  name: "Mode",
                  category: "mode",
                  type: "select",
                  currentValue: "chat",
                  options: [{ value: "chat", name: "Chat" }],
                },
              ]
            : [];
      let finishLoad!: () => void;
      const loading = new Promise<void>((resolve) => {
        finishLoad = resolve;
      });
      const setConfig = vi.fn(async () => {
        if (scenario === "config pending") await loading;
        return {};
      });
      useAgentModelPreferenceStore
        .getState()
        .rememberModel(AGENT_REF.opencode, initial);
      const base = createFixtureHandlers(state);
      const real = createTestClient(base);
      const chats: ManagedChatInfo[] = [];
      const prompts: PromptSessionRequest[] = [];
      const starts: (string | null)[] = [];
      const delayed = scenario === "retry then unknown after refresh";
      let failedRefresh = false;
      const client = createTestClient({
        ...base,
        setSessionConfig: setConfig,
        acknowledgeManaged: async () => {
          chats[0] = { ...chats[0]!, delivery: "acknowledged" };
          return {};
        },
        listManaged: async () => {
          if (delayed && chats[0]?.delivery === "unknown" && !failedRefresh) {
            failedRefresh = true;
            throw new Error("First delivery refresh failed");
          }
          return {
            chats: [...chats],
            permissions: [],
            autoAllowSessionIds: [],
          };
        },
        startManaged: async ({ intentId, agentRef, model }) => {
          starts.push(model);
          const response = await real.session.start({
            workspaceId: "mw",
            agentRef,
            model: null,
          });
          chats.push({
            workspaceId: "mw",
            sessionId: response.session.id,
            intentId,
            relativePath: "opaque",
            path: "/mw",
            state: "available",
            size: null,
            identity: "id",
            delivery: "created",
            createdAt: 1,
            updatedAt: 1,
          });
          return response;
        },
        loadSession: async function* () {
          if (noModels) {
            await loading;
            if (scenario === "load failed")
              throw new Error("failed to load real options");
          }
          if (state.sessions[0]?.status === "stopped") {
            yield { type: "completed" as const };
            return;
          }
          yield {
            type: "session_update" as const,
            update: {
              sessionUpdate: "config_option_update" as const,
              configOptions: state.configOptions,
            },
          };
          yield { type: "completed" as const };
        },
        promptSession: async function* (request) {
          prompts.push(request);
          if (retry && prompts.length === 1)
            throw new Error("Agent disconnected before delivery");
          if (
            scenario.startsWith("retry then unknown") &&
            prompts.length === 2
          ) {
            chats[0] = { ...chats[0]!, delivery: "unknown" };
            throw new Error("Disconnected during delivery");
          }
          if (scenario === "reconnect" && prompts.length === 1) {
            state.configOptions = [
              {
                id: "model",
                name: "Model",
                category: "model",
                type: "select",
                currentValue: "C",
                options: [{ value: "C", name: "Real model C" }],
              },
            ];
            yield {
              type: "session_update" as const,
              update: {
                sessionUpdate: "config_option_update" as const,
                configOptions: state.configOptions,
              },
            };
            throw new RemoteContractError(
              {
                code: "agent_model_discovery_failed",
                params: {},
                requestId: "00000000-0000-4000-8000-000000000001",
              },
              null,
            );
          }
          chats[0] = { ...chats[0]!, delivery: "accepted" };
          yield* real.session.prompt(request);
        },
      });
      const mount = () => {
        const Wrapper = createHookWrapper(
          client,
          createTestQueryClient(),
          createChatStore(client.session),
        );
        return render(
          <Wrapper>
            <AppI18nProvider>
              <PlatformProvider adapter={createStubPlatform()}>
                <TooltipProvider>
                  <WorkspaceView userName="Eric" />
                </TooltipProvider>
              </PlatformProvider>
            </AppI18nProvider>
          </Wrapper>,
        );
      };
      const view = mount();
      const send = () =>
        screen.getByRole("button", { name: /发送消息|Send message/ });
      await user.type(await screen.findByRole("textbox"), "keep this draft");
      const id = useWorkspaceSelectionStore.getState().selection.draftId;
      await user.click(send());
      await waitFor(() => expect(starts).toEqual([initial]));
      if (retry) {
        await waitFor(() => expect(prompts).toHaveLength(1));
        expect(prompts[0]).toMatchObject({ model: "B", managedIntentId: id });
        await waitFor(() =>
          expect(composerText(screen.getByRole("textbox"))).toBe(
            "keep this draft",
          ),
        );
        if (scenario === "retry after restart") {
          view.unmount();
          useWorkspaceSelectionStore.getState().clearSelection();
          usePendingAgentStore.setState({ models: {} });
          useComposerInputStore.getState().reset();
          await useDraftSessionsStore.persist.rehydrate();
          mount();
          await waitFor(() =>
            expect(
              useWorkspaceSelectionStore.getState().selection.sessionId,
            ).toBe("s1"),
          );
          await user.type(await screen.findByRole("textbox"), "{Enter}");
          expect(prompts).toHaveLength(1);
          await user.click(
            await screen.findByRole("button", {
              name: /选择模型|Select model/,
            }),
          );
          await user.click(
            await screen.findByRole("menuitem", { name: "Real model B" }),
          );
        }
        await waitFor(() => expect(send()).toBeEnabled());
        await user.click(send());
      } else if (scenario !== "matching") {
        const verifyGate = async () => {
          await waitFor(() =>
            expect(
              useWorkspaceSelectionStore.getState().selection.sessionId,
            ).toBe("s1"),
          );
          await waitFor(() =>
            expect(composerText(screen.getByRole("textbox"))).toBe(
              "keep this draft",
            ),
          );
          await user.click(send());
          await user.type(screen.getByRole("textbox"), "{Enter}");
          expect(prompts).toHaveLength(0);
          expect(starts).toEqual(["A"]);
          expect(useDraftSessionsStore.getState().drafts[0]?.text).toBe(
            "keep this draft",
          );
        };
        await verifyGate();
        if (
          scenario === "restart" ||
          scenario === "stopped" ||
          scenario === "reconnect"
        ) {
          view.unmount();
          if (scenario !== "restart") state.sessions[0]!.status = "stopped";
          useWorkspaceSelectionStore.getState().clearSelection();
          usePendingAgentStore.setState({
            selections: {},
            models: {},
            switches: {},
          });
          useComposerInputStore.getState().reset();
          await useDraftSessionsStore.persist.rehydrate();
          mount();
          await verifyGate();
        }
        const choose = async (name: string) => {
          await user.click(
            await screen.findByRole("button", {
              name: /选择模型|Select model/,
            }),
          );
          await user.click(await screen.findByRole("menuitem", { name }));
          expect(setConfig).toHaveBeenCalledTimes(
            scenario === "config pending" ? 1 : 0,
          );
        };
        if (scenario === "config pending") {
          await choose("Real model C");
          await user.click(
            await screen.findByRole("button", {
              name: /选择模型|Select model/,
            }),
          );
          const current = await screen.findByRole("menuitem", {
            name: "Real model B",
          });
          expect(current).toHaveAttribute("aria-disabled", "true");
          await user.keyboard("{Escape}");
          await verifyGate();
          await act(async () => finishLoad());
        }
        if (noModels) {
          const name = /使用 Agent 默认模型|Use Agent default model/;
          expect(
            screen.queryByRole("button", { name }),
          ).not.toBeInTheDocument();
          await act(async () => finishLoad());
          if (scenario === "load failed") {
            expect(
              screen.queryByRole("button", { name }),
            ).not.toBeInTheDocument();
            await verifyGate();
            return;
          }
          await user.click(await screen.findByRole("button", { name }));
          expect(prompts).toHaveLength(0);
        } else await choose("Real model B");
        await waitFor(() => expect(send()).toBeEnabled());
        await user.click(send());
        if (scenario === "reconnect") {
          await waitFor(() =>
            expect(composerText(screen.getByRole("textbox"))).toBe(
              "keep this draft",
            ),
          );
          expect(
            Object.values(usePendingAgentStore.getState().models),
          ).not.toContain("B");
          await user.type(screen.getByRole("textbox"), "{Enter}");
          expect(prompts).toHaveLength(1);
          expect(prompts[0]).toMatchObject({
            model: "B",
            sessionId: "s1",
            managedIntentId: id,
          });
          expect(useDraftSessionsStore.getState().drafts[0]?.text).toBe(
            "keep this draft",
          );
          await choose("Real model C");
          await user.click(send());
        }
      }
      await waitFor(() =>
        expect(prompts).toHaveLength(retry || scenario === "reconnect" ? 2 : 1),
      );
      expect(prompts.at(-1)).toMatchObject({
        sessionId: "s1",
        managedIntentId: id,
      });
      expect(JSON.stringify(prompts.at(-1)?.prompt)).toContain(
        "keep this draft",
      );
      expect(prompts.at(-1)?.model).toBe(
        noModels ? undefined : scenario === "reconnect" ? "C" : "B",
      );
      expect(setConfig).toHaveBeenCalledTimes(
        scenario === "config pending" ? 1 : 0,
      );
      expect(starts).toEqual([initial]);
      if (scenario.startsWith("retry then unknown")) {
        if (delayed) await waitFor(() => expect(failedRefresh).toBe(true));
        await user.click(
          await screen.findByRole("button", {
            name: /已核对，继续聊天|I've checked, continue chatting/,
          }),
        );
        await waitFor(() =>
          expect(composerText(screen.getByRole("textbox"))).toBe(""),
        );
        await user.type(screen.getByRole("textbox"), "new question{Enter}");
        await waitFor(() => expect(prompts).toHaveLength(3));
        expect(prompts[2]?.managedIntentId).toBeUndefined();
        expect(prompts[2]?.model).toBeUndefined();
        expect(JSON.stringify(prompts[2]?.prompt)).not.toContain(
          "keep this draft",
        );
        return;
      }
      await waitFor(() =>
        expect(useDraftSessionsStore.getState().drafts).toHaveLength(0),
      );
    },
  );

  it.each([false, true])(
    "sends a PDF-only managed intent and requires reattachment after restart (restart=%s)",
    async (restart) => {
      const user = userEvent.setup();
      const draft = startSessionDraft({ projectId: null, taskId: null });
      const key = `draft:${draft}`;
      const attach = () => {
        useDraftSessionsStore
          .getState()
          .updateContent(draft, { retainedDocuments: true });
        const inputs = useComposerInputStore.getState();
        inputs.setInput(key, {
          ...(inputs.byKey[key] ?? { text: "", images: [] }),
          documents: [
            {
              id: "file",
              name: "confidential.pdf",
              size: 100,
              extension: "pdf",
              mode: "text",
              result: {
                text: "private PDF data",
                warnings: [],
                pdf: {
                  pages: ["private PDF data"],
                  start: 1,
                  end: 1,
                  total: 1,
                  selected: 1,
                },
              },
            },
          ],
        });
      };
      attach();
      if (restart) {
        useDraftSessionsStore.getState().beginSend(draft);
        expect(persistManagedIntent(draft)).toBe(true);
        useComposerInputStore.getState().clear(key);
        await useDraftSessionsStore.persist.rehydrate();
        expect(useDraftSessionsStore.getState().drafts).toMatchObject([
          { id: draft, retainedDocuments: true, sendInFlight: false },
        ]);
      }
      const handlers = createFixtureHandlers(createFixtureState());
      const base = createTestClient(handlers);
      const starts = vi.fn(async ({ agentRef, model }: StartSessionRequest) =>
        base.session.start({ workspaceId: "mw", agentRef, model }),
      );
      const prompts: PromptSessionRequest[] = [];
      const client = createTestClient({
        ...handlers,
        startManaged: ({ agentRef, model }) =>
          starts({ agentRef, model, workspaceId: "mw" }),
        promptSession: async function* (request) {
          prompts.push(request);
          yield* base.session.prompt(request);
        },
      });
      const Wrapper = createHookWrapper(
        client,
        createTestQueryClient(),
        createChatStore(client.session),
      );
      render(
        <Wrapper>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <TooltipProvider>
                <WorkspaceView userName="Eric" />
              </TooltipProvider>
            </PlatformProvider>
          </AppI18nProvider>
        </Wrapper>,
      );
      const input = await screen.findByRole("textbox");
      const send = () =>
        screen.getByRole("button", { name: /发送消息|Send message/ });
      if (restart) {
        expect(
          await screen.findByText(/原附件已过期|Attachments expired/),
        ).toBeInTheDocument();
        await user.type(input, "follow up{Enter}");
        expect(send()).toBeDisabled();
        expect(starts).not.toHaveBeenCalled();
        act(attach);
      }
      await waitFor(() => expect(send()).toBeEnabled());
      await user.click(send());
      await waitFor(() => expect(prompts).toHaveLength(1));
      expect(starts).toHaveBeenCalledOnce();
      expect(prompts[0]?.managedIntentId).toBe(draft);
      expect(JSON.stringify(prompts[0])).toContain("private PDF data");
      const saved = localStorage.getItem(SESSION_DRAFTS_STORAGE_KEY)!;
      expect(saved).not.toContain("private PDF data");
      expect(saved).not.toContain("confidential.pdf");
    },
  );
  it.each([
    ["created", true],
    ["unknown", true],
    ["unknown", false],
    ["acknowledged", true],
    ["acknowledged", false],
    ["accepted", true],
  ] as const)(
    "restores managed intent after restart with %s delivery (original draft=%s) and never sends automatically",
    async (delivery, hasDraft) => {
      const state = createFixtureState();
      const draft = startSessionDraft({ projectId: null, taskId: null });
      if (hasDraft)
        useDraftSessionsStore
          .getState()
          .updateContent(draft, { text: "original question" });
      else useDraftSessionsStore.getState().remove(draft);
      useWorkspaceSelectionStore.getState().clearSelection();
      localStorage.setItem(
        "ora.chat-target.v2",
        hasDraft && delivery === "acknowledged"
          ? "draft:" + draft
          : "session:s1",
      );
      const base = createFixtureHandlers(state);
      await createTestClient(base).session.start({
        workspaceId: "mw",
        agentRef: AGENT_REF.opencode,
        model: null,
      });
      const prompts: PromptSessionRequest[] = [];
      const starts = vi.fn();
      let currentDelivery: string = delivery;
      const acknowledge = vi.fn(async () => {
        currentDelivery = "acknowledged";
        return {};
      });
      let autoAllowSessionIds: string[] = delivery === "accepted" ? ["s1"] : [];
      const queryClient = createTestQueryClient();
      const client = createTestClient({
        ...base,
        startManaged: starts,
        acknowledgeManaged: acknowledge,
        promptSession: async function* (request) {
          prompts.push(request);
          yield* createTestClient(base).session.prompt(request);
        },
        listManaged: async () => ({
          autoAllowSessionIds,
          permissions: [],
          chats: [
            {
              workspaceId: "mw",
              intentId: draft,
              sessionId: "s1",
              relativePath: "opaque",
              delivery: currentDelivery,
              createdAt: 1,
              updatedAt: 1,
              state: "available",
              size: null,
              identity: "id",
              path: "/mw",
            },
          ],
        }),
      });
      const Wrapper = createHookWrapper(
        client,
        queryClient,
        createChatStore(client.session),
      );
      render(
        <Wrapper>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <TooltipProvider>
                <WorkspaceView userName="Eric" />
              </TooltipProvider>
            </PlatformProvider>
          </AppI18nProvider>
        </Wrapper>,
      );
      if (delivery === "created") {
        await waitFor(() =>
          expect(useWorkspaceSelectionStore.getState().selection.draftId).toBe(
            draft,
          ),
        );
        await waitFor(() =>
          expect(composerText(screen.getByRole("textbox"))).toBe(
            "original question",
          ),
        );
        expect(
          screen.getByRole("button", { name: /发送消息|Send message/ }),
        ).toBeEnabled();
      } else {
        await waitFor(() =>
          expect(
            useWorkspaceSelectionStore.getState().selection.sessionId,
          ).toBe("s1"),
        );
        if (delivery === "unknown" || delivery === "acknowledged") {
          const user = userEvent.setup();
          const input = await screen.findByRole("textbox");
          const confirm = /已核对，继续聊天|I've checked, continue chatting/;
          expect(composerText(input)).toBe("");
          if (delivery === "unknown") {
            expect(
              await screen.findByText(/结果待核实|Delivery unknown/),
            ).toBeInTheDocument();
            await user.type(input, "new question{Enter}");
            expect(prompts).toHaveLength(0);
            await user.click(screen.getByRole("button", { name: confirm }));
            await waitFor(() =>
              expect(acknowledge).toHaveBeenCalledWith(
                { intentId: draft, sessionId: "s1" },
                undefined,
              ),
            );
          } else {
            expect(acknowledge).not.toHaveBeenCalled();
            await user.type(input, "new question");
          }
          await waitFor(() =>
            expect(
              screen.queryByRole("button", { name: confirm }),
            ).not.toBeInTheDocument(),
          );
          if (hasDraft)
            expect(screen.getByText("original question")).toBeInTheDocument();
          expect(prompts).toHaveLength(0);
          await user.click(
            screen.getByRole("button", { name: /发送消息|Send message/ }),
          );
          await waitFor(() => expect(prompts).toHaveLength(1));
          expect(prompts[0]?.sessionId).toBe("s1");
          expect(prompts[0]?.managedIntentId).toBeUndefined();
          expect(JSON.stringify(prompts[0])).toContain("new question");
          expect(JSON.stringify(prompts[0])).not.toContain("original question");
          expect(starts).not.toHaveBeenCalled();
          return;
        } else {
          await waitFor(() =>
            expect(useDraftSessionsStore.getState().drafts).toHaveLength(0),
          );
          // Reloading the renderer preserves a grant on the live provider.
          expect(
            await screen.findByText(
              /本次会话自动允许|Auto-allow for this version/,
            ),
          ).toBeInTheDocument();
          // A provider rebuild keeps the session and agent IDs, but drops the grant.
          autoAllowSessionIds = [];
          await queryClient.invalidateQueries({ queryKey: managedChatKey });
          expect(
            await screen.findByText(/每次询问|Ask every time/),
          ).toBeInTheDocument();
        }
      }
      expect(starts).not.toHaveBeenCalled();
      expect(prompts).toHaveLength(0);
    },
  );
  it.each([
    ["accepted", "default"],
    ["accepted", "B"],
    ["unknown", "default"],
    ["refused", "default"],
    ["missing", "default"],
  ] as const)(
    "guards managed queue delivery after first dispatch: %s (%s)",
    async (delivery, model) => {
      const user = userEvent.setup();
      const state = createFixtureState();
      if (model === "B") {
        useAgentModelPreferenceStore
          .getState()
          .rememberModel(AGENT_REF.opencode, model);
        state.configOptions = [
          {
            id: "model",
            name: "Model",
            category: "model",
            type: "select",
            currentValue: model,
            options: [{ value: model, name: "Real model B" }],
          },
        ];
      }
      const base = createFixtureHandlers(state);
      const start = createTestClient(base);
      const chats: ManagedChatInfo[] = [];
      const prompts: PromptSessionRequest[] = [];
      const grants = vi.fn(async () => ({}));
      let release!: () => void;
      const gate = new Promise<void>((r) => {
        release = r;
      });
      const client = createTestClient({
        ...base,
        listManaged: async () => ({
          autoAllowSessionIds: [],
          chats: chats.map((c) => ({ ...c })),
          permissions: [],
        }),
        setManagedAutoAllow: grants,
        recoverManaged: async () => {
          const chat = chats[0]!;
          chat.state = "available";
          chat.identity = "replacement";
          return { ...chat };
        },
        startManaged: async ({ intentId, agentRef, model }) => {
          const response = await start.session.start({
            workspaceId: "managed",
            agentRef,
            model,
          });
          chats.push({
            workspaceId: "managed",
            intentId,
            relativePath: "opaque",
            sessionId: response.session.id,
            delivery: "created",
            createdAt: 1,
            updatedAt: 1,
            path: "/managed",
            state: "available",
            identity: "inode",
            size: null,
          });
          return response;
        },
        promptSession: async function* (request) {
          prompts.push(request);
          if (delivery === "refused" && prompts.length === 1) {
            await gate;
            throw new RemoteContractError(
              {
                code: "prompt_too_large",
                params: {},
                requestId: "00000000-0000-4000-8000-000000000000",
              },
              null,
            );
          }
          chats[0]!.delivery = "accepted";
          yield {
            type: "prompt_accepted",
            turnId: "t" + prompts.length,
            queueSafe: true,
            handoffSettled: false,
          };
          if (prompts.length === 1) await gate;
          yield { type: "completed", stopReason: "end_turn" };
        },
      });
      const query = createTestQueryClient();
      const store = createChatStore(client.session);
      const Wrapper = createHookWrapper(client, query, store);
      render(
        <Wrapper>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <TooltipProvider>
                <WorkspaceView userName="Eric" />
              </TooltipProvider>
            </PlatformProvider>
          </AppI18nProvider>
        </Wrapper>,
      );
      const input = await screen.findByRole("textbox");
      if (delivery === "refused") {
        fireEvent.paste(input, {
          clipboardData: {
            files: [new File(["attached"], "first.txt")],
            getData: () => "",
          },
        });
        await screen.findByText("1: attached");
      }
      await user.type(input, "first{Enter}");
      await waitFor(() => expect(prompts).toHaveLength(1));
      expect(prompts[0]?.managedIntentId).toBe(chats[0]?.intentId);
      if (delivery === "refused") {
        await user.type(await screen.findByRole("textbox"), "newer");
        await act(async () => {
          release();
          await new Promise((r) => setTimeout(r, 0));
        });
        const recovered = () =>
          useDraftSessionsStore
            .getState()
            .drafts.find(
              (d) =>
                d.id !== chats[0]?.intentId &&
                useComposerInputStore.getState().byKey["draft:" + d.id]
                  ?.documents?.[0]?.name === "first.txt",
            );
        await waitFor(() => expect(recovered()?.text).toBe("first"));
        const savedId = recovered()!.id;
        expect(useComposerInputStore.getState().byKey.s1?.text).toBe("newer");
        expect(prompts).toHaveLength(1);
        await user.click(
          screen.getByRole("button", { name: /发送消息|Send message/ }),
        );
        await waitFor(() => expect(prompts).toHaveLength(2));
        expect(prompts[1]?.managedIntentId).toBe(chats[0]?.intentId);
        expect(JSON.stringify(prompts[1]?.prompt)).not.toContain("first.txt");
        await act(async () => {
          await query.invalidateQueries({ queryKey: managedChatKey });
        });
        await waitFor(() =>
          expect(store.getState().conversations.s1?.isResponding).toBe(false),
        );
        expect(recovered()?.id).toBe(savedId);
        expect(recovered()?.text).toBe("first");
        return;
      }
      await act(async () => {
        await query.invalidateQueries({ queryKey: managedChatKey });
      });
      if (model === "B") {
        expect(prompts[0]?.model).toBe(model);
        expect(
          screen.queryByText(/所选模型不可用|selected model is unavailable/i),
        ).not.toBeInTheDocument();
        expect(composerText(screen.getByRole("textbox"))).toBe("");
      }
      await screen.findByRole("button", { name: /^排队$|^Queue$/ });
      await user.type(await screen.findByRole("textbox"), "second{Enter}");
      await waitFor(() =>
        expect(store.getState().queues.s1?.items).toHaveLength(1),
      );
      expect(prompts).toHaveLength(1);
      const original = store.getState().queues.s1!;
      if (delivery === "missing") {
        chats[0]!.state = "missing";
        chats[0]!.identity = null;
      } else chats[0]!.delivery = delivery;
      await act(async () => {
        await query.invalidateQueries({ queryKey: managedChatKey });
        release();
        await new Promise((r) => setTimeout(r, 0));
      });
      await waitFor(() =>
        expect(store.getState().conversations.s1?.isResponding).toBe(false),
      );
      if (delivery === "accepted") {
        expect(prompts).toHaveLength(2);
        expect(prompts[1]).toMatchObject({ sessionId: "s1", queued: true });
        expect(prompts[1]?.managedIntentId).toBeUndefined();
      } else {
        expect(prompts).toHaveLength(1);
        expect(store.getState().queues.s1?.paused).toBe(true);
        if (delivery === "missing") {
          const name = /新建空目录|Create empty folder/;
          await user.click(await screen.findByRole("button", { name }));
          await user.click(
            within(await screen.findByRole("dialog")).getByRole("button", {
              name,
            }),
          );
          await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
          expect(store.getState().queues.s1).toMatchObject({
            identity: original.identity,
            items: original.items,
            paused: true,
          });
          expect(prompts).toHaveLength(1);
          await user.click(
            await screen.findByRole("button", {
              name: /确认新目标并继续|Confirm target and resume/,
            }),
          );
          await waitFor(() => expect(prompts).toHaveLength(2));
          expect(prompts[1]?.managedIntentId).toBeUndefined();
        }
      }
      expect(grants).not.toHaveBeenCalled();
    },
  );

  it("opens a writable managed draft without a project", async () => {
    const state = createFixtureState();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const textbox = await screen.findByRole("textbox");
    await waitFor(() =>
      expect(textbox).toHaveAttribute("contenteditable", "true"),
    );
    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      draftId: expect.any(String),
      projectId: null,
    });
    expect(document.querySelector('[data-slot="composer-context"]')).toBeNull();
  });

  it("keeps agent selection enabled while an untouched chat cannot send", async () => {
    const user = userEvent.setup();
    useSettingsStore.setState({ settings: { ...DEFAULT_SETTINGS } });
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const textbox = await screen.findByRole("textbox");
    expect(textbox).toHaveAttribute("aria-disabled", "true");
    const modelSelector = screen.getByRole("button", {
      name: /选择模型|Select model/,
    });
    expect(modelSelector).toBeEnabled();

    await user.click(modelSelector);
    await user.click(await screen.findByText("OpenCode"));

    await waitFor(() => expect(textbox).toBeEnabled());
    expect(useSettingsStore.getState().settings.agentCli).toBe(
      AGENT_REF.opencode,
    );
  });

  it("gates only the send button while the chosen agent is unreachable", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const entry = state.agentRuntimeStatuses.find(
      (candidate) => candidate.agentRef === AGENT_REF.opencode,
    );
    entry!.status = "unavailable";
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const textbox = await screen.findByRole("textbox");
    await user.type(textbox, "hello");
    // With text typed the only reason left to refuse a send is the agent, so
    // the gate — not the empty composer — is what dims the button here.
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: /发送消息|Send message/ }),
      ).toHaveAttribute("aria-disabled", "true"),
    );
    expect(composerText(textbox)).toBe("hello");
    // The state is fixable from the picker, so it must stay actionable.
    expect(
      screen.getByRole("button", { name: /选择模型|Select model/ }),
    ).toBeEnabled();

    await user.hover(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );
    expect(
      await screen.findByText(
        /请先选择一个可用的Agent模型|Pick an available agent/,
      ),
    ).toBeVisible();
  });

  it("names a deleted project folder, refuses to send into it, and recovers on a re-check", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.workspaces = [
      {
        id: "workspace-p1",
        projectId: "p1",
        kind: "main",
        lifecycle: "active",
        directory: { kind: "missing", path: "/gone/ora" },
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const discover = vi.spyOn(client.agentRuntime, "discover");
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const banner = (
      await screen.findByText(/\/gone\/ora/)
    ).closest<HTMLElement>('[role="alert"]')!;
    expect(banner).toHaveAttribute("data-workspace-directory", "missing");
    expect(
      within(banner).getByText(/项目目录不存在|Project folder not found/),
    ).toBeVisible();

    const textbox = await screen.findByRole("textbox");
    await user.type(textbox, "hello");
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: /发送消息|Send message/ }),
      ).toHaveAttribute("aria-disabled", "true"),
    );
    await user.hover(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );
    expect(
      await screen.findByText(
        /项目目录不存在，恢复目录后才能发送|The project folder is missing; restore it to send/,
      ),
    ).toBeVisible();
    // Discovery can only fail while the folder is gone, so it is not asked at all.
    expect(discover).not.toHaveBeenCalled();

    state.workspaces = state.workspaces.map((workspace) => ({
      ...workspace,
      directory: { kind: "present", git: "repository" },
    }));
    await user.click(
      within(banner).getByRole("button", { name: /重新检查|Check again/ }),
    );
    await waitFor(() =>
      expect(
        document.querySelector('[data-workspace-directory="missing"]'),
      ).toBeNull(),
    );
    await waitFor(() =>
      expect(discover).toHaveBeenCalledWith(
        expect.objectContaining({ workspaceId: "workspace-p1" }),
      ),
    );
  });

  it("does not repeat the default direct-chat mode in the composer context", async () => {
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await waitFor(() => expect(screen.getByRole("textbox")).toBeEnabled());
    expect(
      screen.getByRole("button", { name: /选择项目|Select project/ }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /选择启动模式|Select launch mode/ }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /选择分支|Select branch/ }),
    ).toBeNull();
    expect(screen.queryByText(/直聊|Direct chat/)).toBeNull();
    expect(
      screen.queryByRole("button", { name: /Spec 模式|Spec mode/ }),
    ).toBeNull();
    expect(screen.queryByText("Spec 模式")).toBeNull();
  });

  it("shows only worktrees in the worktree context menu", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Current worktree",
      },
      {
        id: "t2",
        projectId: "p1",
        workspaceId: "workspace-t2",
        title: "Other worktree",
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectTask("t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await user.click(
      await screen.findByRole("button", { name: /选择分支|Select branch/ }),
    );

    expect(screen.getByText("Other worktree")).toBeInTheDocument();
    expect(screen.queryByText(/^直聊$|^Direct chat$/)).toBeNull();
    expect(
      screen.getByText(/创建并检出新分支|Create and checkout a new branch/),
    ).toBeInTheDocument();
  });

  it("hands over the next draft once, then edits and drains it without overwriting a newer draft", async () => {
    let start!: () => void;
    const startGate = new Promise<void>((r) => {
      start = r;
    });
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    const calls: string[] = [];
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      startSession: async (request, options) => {
        calls.push("start");
        await startGate;
        return baseClient.session.start(request, options);
      },
      promptSession: async function* (request, options) {
        calls.push(JSON.stringify(request.prompt));
        if (calls.length === 2) await gate;
        yield* baseClient.session.prompt(request, options);
      },
    });
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const composer = await screen.findByRole("textbox");
    await waitFor(() => expect(composer).toBeEnabled());

    await user.type(composer, "first{Enter}");
    await waitFor(() => expect(calls).toEqual(["start"]));
    await user.type(composer, "second");
    await act(async () => {
      start();
      await new Promise((r) => setTimeout(r, 0));
    });
    const queue = await screen.findByRole("button", { name: /^排队$|^Queue$/ });
    await waitFor(() => expect(composerText(composer)).toBe("second"));
    expect(chatStore.getState().queues.s1?.items ?? []).toHaveLength(0);
    await user.click(queue);
    expect(chatStore.getState().queues.s1?.items.map((i) => i.text)).toEqual([
      "second",
    ]);
    const list = within(
      await screen.findByRole("region", { name: /排队中|Queued/ }),
    );
    await user.click(list.getByRole("button", { name: /编辑|Edit/ }));
    const edit = list.getByRole("textbox");
    await user.clear(edit);
    await user.type(edit, "revised");
    await user.click(list.getByRole("button", { name: /保存|Save/ }));
    await user.type(composer, "third{Enter}");
    const remove = list.getAllByRole("button", { name: /移除|Remove/ });
    expect(remove).toHaveLength(2);
    await user.click(remove[1]!);
    await user.type(composer, "draft");
    release();
    await waitFor(() =>
      expect(chatStore.getState().conversations.s1?.isResponding).toBe(false),
    );
    expect(calls).toHaveLength(2);
    await user.keyboard("{Enter}");
    expect(
      chatStore.getState().queues.s1?.items.map((item) => item.text),
    ).toEqual(["revised", "draft"]);
    expect(calls).toHaveLength(2);
    await user.click(list.getAllByRole("button", { name: /移除|Remove/ })[1]!);
    await user.type(composer, "draft");
    await user.click(list.getByRole("button", { name: /继续|Resume/ }));
    await waitFor(() => expect(calls).toHaveLength(3));
    expect(calls[2]).toContain("revised");
    expect(composer).toHaveTextContent("draft");
    expect(chatStore.getState().queues.s1).toBeUndefined();
  });

  it("sends an ordinary chat through the project's main workspace", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    const calls: string[] = [];
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      startSession: async (request, options) => {
        calls.push("start");
        return baseClient.session.start(request, options);
      },
      promptSession: async function* (request, options) {
        calls.push("prompt");
        yield* baseClient.session.prompt(request, options);
      },
    });
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const composer = await screen.findByRole("textbox");
    await waitFor(() => expect(composer).toBeEnabled());
    expect(screen.queryByText(/直聊|Direct chat/)).toBeNull();
    const message = "你好   workspace mode";
    await user.type(composer, message);
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );

    await waitFor(() => {
      expect(useWorkspaceSelectionStore.getState().selection).toEqual({
        projectId: "p1",
        taskId: null,
        sessionId: "s1",
        workflowRunId: null,
        draftId: null,
      });
    });
    expect(screen.getByText(/你好\s+workspace mode/)).toBeInTheDocument();
    expect(
      screen.getByRole("status", {
        name: /Agent 会话已建立|Agent session established/,
      }),
    ).toBeInTheDocument();
    expect(state.tasks).toEqual([]);
    await waitFor(() => {
      expect(state.sessions).toEqual([
        {
          id: "s1",
          workspaceId: "workspace-p1",
          agentRef: AGENT_REF.opencode,
          status: "running",
          title: null,
          historyState: { type: "writable" },
          mcpSelection: { mode: "automatic" },
        },
      ]);
      expect(calls).toEqual(["start", "prompt"]);
    });
    expect(useWorkspaceSelectionStore.getState().selection).toEqual({
      projectId: "p1",
      taskId: null,
      sessionId: "s1",
      workflowRunId: null,
      draftId: null,
    });
    expect(chatStore.getState().conversations.s1?.isLoaded).toBe(true);
  });

  describe("with a Skill picked from the menu", () => {
    const selectedSkills = [{ skillId: "local-review", name: "review" }];

    /** Opens project `p1` with one Skill and one role; `beforePrompt` runs ahead of each prompt. */
    const renderProject = (
      prompts: PromptSessionRequest[],
      beforePrompt: () => Promise<void> = async () => {},
    ) => {
      const state = createFixtureState();
      state.projects = [{ id: "p1", name: "Ora" }];
      state.skills = [
        {
          id: "local-review",
          namespace: "local",
          name: "review",
          description: "Reviews a change",
          source: { kind: "local" },
          availability: "available",
        },
      ];
      state.agents = [
        {
          id: "a1",
          namespace: "local",
          name: "designer",
          description: "Draws screens",
        },
      ];
      const handlers: TestHandlers = createFixtureHandlers(state);
      const baseClient = createTestClient(handlers);
      const client: ContractsClient = createTestClient({
        ...handlers,
        promptSession: async function* (request, options) {
          prompts.push(request);
          await beforePrompt();
          yield* baseClient.session.prompt(request, options);
        },
      });
      const chatStore = createChatStore(client.session);
      const Wrapper = createHookWrapper(
        client,
        createTestQueryClient(),
        chatStore,
      );
      useWorkspaceSelectionStore.getState().selectProject("p1");
      render(
        <Wrapper>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <TooltipProvider>
                <WorkspaceView userName="Eric" />
              </TooltipProvider>
            </PlatformProvider>
          </AppI18nProvider>
        </Wrapper>,
      );
      return chatStore;
    };

    const skillRefusal = () =>
      new RemoteContractError(
        {
          code: "selected_skill_unavailable",
          params: { skillName: "review", position: 1 },
          requestId: "00000000-0000-4000-8000-000000000000",
        },
        null,
      );

    const pickReview = async (user: ReturnType<typeof userEvent.setup>) => {
      const composer = await screen.findByRole("textbox");
      await waitFor(() => expect(composer).toBeEnabled());
      await user.type(composer, "/");
      await user.click(await screen.findByRole("option", { name: "review" }));
      return composer;
    };

    it("delivers attachment contents alongside a Skill and records only the name", async () => {
      const user = userEvent.setup();
      const prompts: PromptSessionRequest[] = [];
      const store = renderProject(prompts);
      await screen.findByRole("textbox");
      const input =
        document.querySelector<HTMLInputElement>('input[type="file"]')!;
      await user.upload(
        input,
        new File(["confidential @designer"], "facts.md"),
      );
      await screen.findByText("1: confidential @designer");
      const composer = await pickReview(user);
      await user.type(composer, "check{Enter}");
      await waitFor(() => expect(prompts).toHaveLength(1));
      expect(prompts[0].prompt).toEqual([
        {
          type: "text",
          text: expect.stringContaining("[skill 1: review] check"),
        },
      ]);
      expect(JSON.stringify(prompts[0].prompt)).toContain(
        "1: confidential @designer",
      );
      expect(JSON.stringify(prompts[0].prompt)).not.toContain("Draws screens");
      expect(prompts[0].recordPrompt).toEqual([
        { type: "text", text: "$review check\n\n📎 facts.md" },
      ]);
      expect(prompts[0].selectedSkills).toEqual(selectedSkills);
      await waitFor(() =>
        expect(store.getState().conversations.s1?.isResponding).toBe(false),
      );
    });
    it("sends the pick from a new chat and from an existing one", async () => {
      const user = userEvent.setup();
      const prompts: PromptSessionRequest[] = [];
      const chatStore = renderProject(prompts);

      const composer = await pickReview(user);
      await user.type(composer, "this{Enter}");
      await waitFor(() => expect(prompts).toHaveLength(1));
      expect(prompts[0]).toEqual({
        sessionId: "s1",
        messageId: expect.any(String),
        prompt: [{ type: "text", text: "[skill 1: review] this" }],
        recordPrompt: [{ type: "text", text: "$review this" }],
        selectedSkills,
      });
      await waitFor(() =>
        expect(chatStore.getState().conversations.s1?.isResponding).toBe(false),
      );

      // A role's content follows the marked text, so the agent reads both.
      const again = await pickReview(user);
      await user.type(again, "as @designer {Enter}");
      await waitFor(() => expect(prompts).toHaveLength(2));
      expect(prompts[1]).toEqual({
        sessionId: "s1",
        messageId: expect.any(String),
        prompt: [
          {
            type: "text",
            text: [
              "[skill 1: review] as @designer",
              "",
              "以下是用户在本次对话中引用的角色完整信息：",
              "",
              "【角色：designer】",
              "描述：Draws screens",
            ].join("\n"),
          },
        ],
        recordPrompt: [{ type: "text", text: "$review as @designer" }],
        selectedSkills,
      });
    });

    it.each([
      "session_busy",
      "selected_skill_unavailable",
      "workspace_busy",
      "prompt_too_large",
      "prompt_empty",
      "transport_failure",
      "session_stopped",
      "agent_start_failed",
      "agent_model_discovery_failed",
    ] as const)(
      "parks unacknowledged first documents separately after adoption: %s",
      async (code) => {
        const prompts: PromptSessionRequest[] = [];
        let refuse!: () => void;
        // Direct sends reattach once on a stopped session before the first event.
        // Refuse that attempt too, without another user action.
        const refusal = new Promise<void>((_, reject) => {
          refuse = () =>
            reject(
              code === "transport_failure"
                ? new Error("connection lost")
                : code === "selected_skill_unavailable"
                  ? skillRefusal()
                  : new RemoteContractError(
                      {
                        ...(code === "workspace_busy"
                          ? { code, params: { holders: [] } }
                          : { code, params: {} }),
                        requestId: "00000000-0000-4000-8000-000000000000",
                      },
                      null,
                    ),
            );
        });
        renderProject(prompts, () => refusal);
        const user = userEvent.setup();
        const composer = await screen.findByRole("textbox");
        await waitFor(() => expect(composer).toBeEnabled());
        fireEvent.paste(composer, {
          clipboardData: {
            files: [new File(["original"], "first.txt")],
            getData: () => "",
          },
        });
        await screen.findByText("1: original");
        await user.click(
          screen.getByRole("button", { name: /发送消息|Send message/ }),
        );
        await waitFor(() => expect(prompts).toHaveLength(1));
        await user.type(await screen.findByRole("textbox"), "later");
        await act(async () => {
          refuse();
          await new Promise((r) => setTimeout(r, 0));
        });
        await waitFor(() => {
          const inputs = useComposerInputStore.getState().byKey;
          expect(inputs.s1?.text).toBe("later");
          expect(inputs.s1?.documents).toBeUndefined();
          expect(
            useDraftSessionsStore
              .getState()
              .drafts.filter(
                (d) =>
                  inputs["draft:" + d.id]?.documents?.[0]?.name === "first.txt",
              ),
          ).toHaveLength(1);
        });
        expect(prompts).toHaveLength(code === "session_stopped" ? 2 : 1);
      },
    );

    it("leaves the user where they went when the first message is refused", async () => {
      const user = userEvent.setup();
      const prompts: PromptSessionRequest[] = [];
      let refuse = () => {};
      const chatStore = renderProject(
        prompts,
        () =>
          new Promise((_, reject) => {
            refuse = () => reject(skillRefusal());
          }),
      );
      await user.type(await pickReview(user), "this{Enter}");
      await waitFor(() => expect(prompts).toHaveLength(1));
      expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
        "s1",
      );

      act(() => useWorkspaceSelectionStore.getState().selectProject("p1"));
      refuse();

      await waitFor(() =>
        expect(useComposerInputStore.getState().byKey.s1?.text).toBe(
          "$review this",
        ),
      );
      expect(chatStore.getState().conversations.s1?.isResponding).toBe(false);
      expect(
        useWorkspaceSelectionStore.getState().selection.sessionId,
      ).toBeNull();
    });

    it("returns each refused first message to its own session when two overlap", async () => {
      const user = userEvent.setup();
      const prompts: PromptSessionRequest[] = [];
      const refusals: (() => void)[] = [];
      renderProject(
        prompts,
        () =>
          new Promise((_, reject) => {
            refusals.push(() => reject(skillRefusal()));
          }),
      );
      const leave = () =>
        act(() => useWorkspaceSelectionStore.getState().selectProject("p1"));
      const draft = (sessionId: string) =>
        useComposerInputStore.getState().byKey[sessionId]?.text;
      await user.type(await pickReview(user), "one{Enter}");
      await waitFor(() => expect(prompts).toHaveLength(1));
      leave();
      await user.type(await pickReview(user), "two{Enter}");
      await waitFor(() => expect(prompts).toHaveLength(2));
      leave();

      refusals[0]!();
      await waitFor(() => expect(draft("s1")).toBe("$review one"));
      expect(draft("s2")).toBeUndefined();

      refusals[1]!();
      await waitFor(() => expect(draft("s2")).toBe("$review two"));
      expect(draft("s1")).toBe("$review one");
    });

    it("puts a refused message back when the user returned to it after sending elsewhere", async () => {
      const user = userEvent.setup();
      const prompts: PromptSessionRequest[] = [];
      const refusals: (() => void)[] = [];
      renderProject(
        prompts,
        () =>
          new Promise((_, reject) => {
            refusals.push(() => reject(skillRefusal()));
          }),
      );
      const { selectProject, selectSessionBeforeTask } =
        useWorkspaceSelectionStore.getState();
      await user.type(await pickReview(user), "one{Enter}");
      await waitFor(() => expect(prompts).toHaveLength(1));
      act(() => selectProject("p1"));
      await user.type(await pickReview(user), "two{Enter}");
      await waitFor(() => expect(prompts).toHaveLength(2));
      act(() => selectSessionBeforeTask("s1", "p1"));

      refusals[0]!();

      await waitFor(() =>
        expect(screen.getByRole("textbox")).toHaveTextContent("review one"),
      );
      expect(useComposerInputStore.getState().byKey.s1?.text).toBe(
        "$review one",
      );
      expect(useComposerInputStore.getState().byKey.s2).toBeUndefined();
    });
  });

  it("explains a start refused for a vanished folder and reveals the missing-folder banner", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const client: ContractsClient = createTestClient({
      ...createFixtureHandlers(state),
      // The folder disappears after the workspace list last probed it, so only the start
      // refusal reveals it.
      startSession: async () => {
        state.workspaces = state.workspaces.map((workspace) => ({
          ...workspace,
          directory: { kind: "missing", path: "/gone/ora" },
        }));
        throw new RemoteContractError(
          {
            code: "workspace_unavailable",
            params: {},
            requestId: "00000000-0000-4000-8000-000000000003",
          },
          null,
        );
      },
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const composer = await screen.findByRole("textbox");
    await waitFor(() => expect(composer).toBeEnabled());
    await user.type(composer, "hello");
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );

    const failures = await screen.findAllByText(
      /无法访问项目目录|The project folder can't be accessed/,
    );
    expect(failures.length).toBeGreaterThan(0);
    expect(screen.queryByText(/Remote Ora request failed/)).toBeNull();
    expect(
      await screen.findByText(/项目目录不存在|Project folder not found/),
    ).toBeVisible();
  });

  it("retries an ordinary chat with a fresh main-workspace session after attach fails", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    let attachCalls = 0;
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      startSession: async (request, options) => {
        attachCalls += 1;
        if (attachCalls === 1) throw new Error("session unavailable");
        return baseClient.session.start(request, options);
      },
    });
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const composer = await screen.findByRole("textbox");
    await waitFor(() => expect(composer).toBeEnabled());
    await user.type(composer, "first attempt");
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "session unavailable",
    );
    expect(state.tasks).toHaveLength(0);
    expect(state.sessions).toHaveLength(0);
    expect(useWorkspaceSelectionStore.getState().selection.taskId).toBeNull();

    await user.type(screen.getByRole("textbox"), "retry");
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );

    await waitFor(() => expect(state.sessions).toHaveLength(1));
    expect(attachCalls).toBe(2);
    expect(state.tasks).toHaveLength(0);
  });

  it("unbinds a draft and restores dismissibility when attach fails after bind", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    let attachCalls = 0;
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      startSession: async (request, options) => {
        attachCalls += 1;
        if (attachCalls === 1) throw new Error("session unavailable");
        return baseClient.session.start(request, options);
      },
    });
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    const draftId = startSessionDraft({ projectId: "p1", taskId: null });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const composer = await screen.findByRole("textbox");
    await waitFor(() => expect(composer).toBeEnabled());
    await user.type(composer, "from draft");
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );

    await waitFor(() => {
      const draft = useDraftSessionsStore
        .getState()
        .drafts.find((candidate) => candidate.id === draftId);
      expect(draft?.pendingSessionId).toBeNull();
      expect(useWorkspaceSelectionStore.getState().selection.draftId).toBe(
        draftId,
      );
    });
    await waitFor(() => expect(composerText(composer)).toBe("from draft"));
    expect(attachCalls).toBe(1);
    expect(state.sessions).toHaveLength(0);
  });

  it("keeps the started session when synchronous send setup fails", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    const draftId = startSessionDraft({ projectId: "p1", taskId: null });
    const rekey = vi
      .spyOn(useComposerInputStore.getState(), "rekey")
      .mockImplementationOnce(() => {
        throw new Error("rekey failed");
      });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const composer = await screen.findByRole("textbox");
    await waitFor(() => expect(composer).toBeEnabled());
    await user.type(composer, "restore after setup");
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );

    // `start` persists before any of this setup runs, so the recovery boundary
    // is behind us: restoring the draft would leave a phantom row pointing at a
    // session the backend really created.
    await waitFor(() => expect(state.sessions).toHaveLength(1));
    const sessionId = state.sessions[0]!.id;
    await waitFor(() =>
      expect(useWorkspaceSelectionStore.getState().selection).toEqual(
        expect.objectContaining({ sessionId, draftId: null }),
      ),
    );
    expect(
      useDraftSessionsStore
        .getState()
        .drafts.find((candidate) => candidate.id === draftId),
    ).toBeUndefined();
    rekey.mockRestore();
  });

  it("keeps the persisted session selected when prompt fails after attach", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      promptSession: async function* () {
        yield* [];
        throw new Error("provider disconnected");
      },
    });
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    const draftId = startSessionDraft({ projectId: "p1", taskId: null });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const composer = await screen.findByRole("textbox");
    await waitFor(() => expect(composer).toBeEnabled());
    await user.type(composer, "after attach");
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );

    await waitFor(() => expect(state.sessions).toHaveLength(1));
    await waitFor(() =>
      expect(useWorkspaceSelectionStore.getState().selection).toEqual(
        expect.objectContaining({
          sessionId: state.sessions[0]?.id,
          draftId: null,
        }),
      ),
    );
    // recoverFailedDraftSend must not run after attach: stay on the session and
    // drop the muted row immediately rather than unbound-retrying it.
    expect(
      useDraftSessionsStore.getState().drafts.find((d) => d.id === draftId),
    ).toBeUndefined();
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "provider disconnected",
    );
  });

  it.each(["", "next draft", "documents only"])(
    "recovers an abandoned first send separately from %s",
    async (next) => {
      const user = userEvent.setup();
      const state = createFixtureState();
      state.projects = [{ id: "p1", name: "Ora" }];
      state.tasks = [
        {
          id: "t1",
          projectId: "p1",
          workspaceId: "workspace-t1",
          title: "Existing",
        },
      ];
      state.sessions = [
        {
          id: "s-other",
          workspaceId: "workspace-t1",
          agentRef: AGENT_REF.opencode,
          status: "running",
          title: "Other",
          historyState: { type: "writable" },
          mcpSelection: { mode: "automatic" },
        },
      ];
      const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
      const baseClient = createTestClient(baseClientHandlers);
      let releaseStart!: () => void;
      const startGate = new Promise<void>((resolve) => {
        releaseStart = resolve;
      });
      const client: ContractsClient = createTestClient({
        ...baseClientHandlers,
        startSession: async (request, options) => {
          await startGate;
          return baseClient.session.start(request, options);
        },
      });
      const chatStore = createChatStore(client.session);
      const Wrapper = createHookWrapper(
        client,
        createTestQueryClient(),
        chatStore,
      );
      const draftId = startSessionDraft({ projectId: "p1", taskId: null });

      render(
        <Wrapper>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <TooltipProvider>
                <WorkspaceView userName="Eric" />
              </TooltipProvider>
            </PlatformProvider>
          </AppI18nProvider>
        </Wrapper>,
      );

      const composer = await screen.findByRole("textbox");
      await waitFor(() => expect(composer).toBeEnabled());
      const documentsOnly = next === "documents only";
      if (!documentsOnly) await user.type(composer, "leave mid send");
      if (next) {
        fireEvent.paste(composer, {
          clipboardData: {
            files: [new File(["fixture doc"], "spec.txt")],
            getData: () => "",
          },
        });
        await screen.findByText("1: fixture doc");
      }
      await user.click(
        screen.getByRole("button", { name: /发送消息|Send message/ }),
      );
      await waitFor(() =>
        expect(
          screen.getByRole("button", { name: /正在启动|Starting/i }),
        ).toBeInTheDocument(),
      );

      if (documentsOnly) {
        fireEvent.paste(composer, {
          clipboardData: {
            files: [new File(["second doc"], "newer.txt")],
            getData: () => "",
          },
        });
        await screen.findByText("1: second doc");
      } else if (next) await user.type(composer, next);
      await act(() => {
        useWorkspaceSelectionStore
          .getState()
          .selectSession("s-other", "t1", "p1");
      });
      await flushComposerEffects();
      // The start resolve continues through Promise chains after release; flush a
      // macrotask so abandon repark / pendingSend clear stay inside act.
      await act(async () => {
        releaseStart();
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      await flushComposerEffects();

      if (documentsOnly) {
        await waitFor(() => {
          const inputs = useComposerInputStore.getState().byKey;
          expect(
            inputs["draft:" + draftId]?.documents?.map((file) => file.name),
          ).toEqual(["newer.txt"]);
          const recovered = useDraftSessionsStore
            .getState()
            .drafts.find(
              (d) =>
                d.id !== draftId &&
                inputs["draft:" + d.id]?.documents?.some(
                  (file) => file.name === "spec.txt",
                ),
            );
          expect(recovered).toBeDefined();
        });
        await act(() =>
          useWorkspaceSelectionStore
            .getState()
            .selectDraft(draftId, null, "p1"),
        );
        await flushComposerEffects();
        await screen.findByText("1: second doc");
        await act(() =>
          useWorkspaceSelectionStore
            .getState()
            .selectSession("s-other", "t1", "p1"),
        );
        await flushComposerEffects();
        expect(
          useDraftSessionsStore.getState().drafts.some((d) => d.id === draftId),
        ).toBe(true);
        expect(
          useComposerInputStore
            .getState()
            .byKey["draft:" + draftId]?.documents?.map((file) => file.name),
        ).toEqual(["newer.txt"]);
        return;
      }
      await waitFor(() =>
        expect(
          useDraftSessionsStore.getState().drafts.find((d) => d.id === draftId)
            ?.text,
        ).toBe(next || "leave mid send"),
      );

      await act(() => {
        useWorkspaceSelectionStore.getState().selectDraft(draftId, null, "p1");
      });
      await flushComposerEffects();
      await waitFor(() =>
        expect(composerText(composer)).toBe(next || "leave mid send"),
      );
      if (next)
        expect(
          useDraftSessionsStore
            .getState()
            .drafts.some(
              (d) => d.id !== draftId && d.text === "leave mid send",
            ),
        ).toBe(true);
      if (next) {
        const recovered = useDraftSessionsStore
          .getState()
          .drafts.find((d) => d.id !== draftId && d.text === "leave mid send");
        expect(
          useComposerInputStore.getState().byKey["draft:" + recovered?.id]
            ?.documents,
        ).toHaveLength(1);
      }
      // Wait for the editor to publish the restored text to the send gate.
      await waitFor(() =>
        expect(
          screen.getByRole("button", { name: /发送消息|Send message/ }),
        ).toBeEnabled(),
      );
    },
  );

  it("creates a fresh session when a retry follows a failed start", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    // An already-existing task keeps both attempts on one chat surface, so no
    // task-creation side effect can re-target the retry.
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Existing task",
      },
    ];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    let startCalls = 0;
    const startedSessionIds: string[] = [];
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      startSession: async (request, options) => {
        startCalls += 1;
        // A start that fails leaves nothing behind on either side: the backend
        // releases the provider session it had created, and the client holds
        // no identifier it could retry against.
        if (startCalls === 1) throw new Error("session unavailable");
        const response = await baseClient.session.start(request, options);
        startedSessionIds.push(response.session.id);
        return response;
      },
    });
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectTask("t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const composer = await screen.findByRole("textbox");
    await waitFor(() => expect(composer).toBeEnabled());
    await user.type(composer, "first attempt");
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "session unavailable",
    );

    await user.type(screen.getByRole("textbox"), "retry");
    await user.click(
      screen.getByRole("button", { name: /发送消息|Send message/ }),
    );

    await waitFor(() => expect(state.sessions).toHaveLength(1));
    expect(startCalls).toBe(2);
    // Only the retry produced a session, and it is the one now persisted.
    expect(startedSessionIds).toEqual([state.sessions[0]!.id]);
  });

  it("shows a model switch that never reached the agent", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Configured",
      },
    ];
    state.sessions = [
      {
        id: "s1",
        workspaceId: "workspace-t1",
        agentRef: AGENT_REF.opencode,
        status: "running",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      loadSession: async function* () {
        yield {
          type: "session_update" as const,
          update: {
            sessionUpdate: "config_option_update" as const,
            configOptions: state.configOptions,
          },
        };
        yield { type: "completed" as const };
      },
      setSessionConfig: async () => {
        throw new Error("agent unreachable");
      },
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const picker = await screen.findByRole("button", {
      name: /选择模型|Select model/,
    });
    await waitFor(() => expect(picker).toHaveTextContent("Big Pickle"));
    await user.click(picker);
    await user.click(
      await screen.findByRole("menuitem", { name: "Small Pickle" }),
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "agent unreachable",
    );
    // The rejected switch must not be shown as if it took effect.
    expect(picker).toHaveTextContent("Big Pickle");
  });

  it("keeps a model picked before the first send across a remount", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    const discover = vi.fn(baseClient.agentRuntime.discover);
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      discoverAgent: discover,
    });
    // One query client and one chat store across both renders, so this is the
    // same app session leaving a surface and coming back to it.
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    const renderView = () =>
      render(
        <Wrapper>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <TooltipProvider>
                <WorkspaceView userName="Eric" />
              </TooltipProvider>
            </PlatformProvider>
          </AppI18nProvider>
        </Wrapper>,
      );

    const first = renderView();
    let picker = await screen.findByRole("button", {
      name: /选择模型|Select model/,
    });
    await waitFor(() => expect(picker).toHaveTextContent("Big Pickle"));
    await user.click(picker);
    await user.click(
      await screen.findByRole("menuitem", { name: "Small Pickle" }),
    );
    await waitFor(() => expect(picker).toHaveTextContent("Small Pickle"));

    first.unmount();
    renderView();

    picker = await screen.findByRole("button", {
      name: /选择模型|Select model/,
    });
    // Nothing was sent, so the pick is still only an intent — one that belongs
    // to this surface and must survive leaving it and coming back.
    await waitFor(() => expect(picker).toHaveTextContent("Small Pickle"));
    // Discovery is a cached query keyed by agent and workspace, so returning to
    // the same surface asks the plugin nothing new.
    expect(discover).toHaveBeenCalledOnce();
  });

  it("says the model list is still arriving while discovery is open", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    let openHandshake: (response: DiscoverAgentResponse) => void = () => {};
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      discoverAgent: () =>
        new Promise<DiscoverAgentResponse>((resolve) => {
          openHandshake = resolve;
        }),
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await user.click(
      await screen.findByRole("button", { name: /选择模型|Select model/ }),
    );
    const menu = await screen.findByRole("menu");
    expect(within(menu).getByText(/加载中|Loading/)).toBeInTheDocument();
    // Announcing "no models" here would be a definite answer to a question the
    // agent has not been asked yet.
    expect(
      within(menu).queryByText(/未提供可选模型|offers no model choice/),
    ).toBeNull();

    openHandshake({
      models: [
        { id: "opencode/big-pickle", displayName: "Big Pickle", default: true },
        {
          id: "opencode/small-pickle",
          displayName: "Small Pickle",
          default: false,
        },
      ],
    });

    expect(
      await screen.findByRole("menuitem", { name: "Small Pickle" }),
    ).toBeInTheDocument();
  });

  it("carries a model picked before the first send into startSession", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    const started: StartSessionRequest[] = [];
    const setConfig = vi.fn(baseClient.session.setConfig);
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      setSessionConfig: setConfig,
      startSession: async (request, options) => {
        started.push(request);
        return baseClient.session.start(request, options);
      },
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await user.click(
      await screen.findByRole("button", { name: /选择模型|Select model/ }),
    );
    await user.click(
      await screen.findByRole("menuitem", { name: "Small Pickle" }),
    );
    // No session exists, so there is nothing to configure yet: the choice is
    // recorded locally rather than sent anywhere.
    expect(setConfig).not.toHaveBeenCalled();
    expect(started).toEqual([]);

    await user.keyboard("{Escape}");
    await user.type(await screen.findByRole("textbox"), "hello");
    await user.keyboard("{Enter}");

    // The first send is where that intent is spent, in the same call that
    // creates the session — so the very first turn runs on the chosen model.
    await waitFor(() =>
      expect(started).toEqual([
        {
          workspaceId: "workspace-p1",
          agentRef: AGENT_REF.opencode,
          model: "opencode/small-pickle",
        },
      ]),
    );
    expect(setConfig).not.toHaveBeenCalled();
  });

  it("starts an untouched chat on the model remembered for its agent", async () => {
    const user = userEvent.setup();
    useAgentModelPreferenceStore.setState({
      models: { [AGENT_REF.opencode]: "opencode/small-pickle" },
    });
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    const started: StartSessionRequest[] = [];
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      startSession: async (request, options) => {
        started.push(request);
        return baseClient.session.start(request, options);
      },
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    // The picker is never opened: what the surface is labelled with has to be
    // what the send asks for, or the first turn silently runs on another model.
    await user.type(await screen.findByRole("textbox"), "hello");
    await user.keyboard("{Enter}");

    await waitFor(() =>
      expect(started).toEqual([
        {
          workspaceId: "workspace-p1",
          agentRef: AGENT_REF.opencode,
          model: "opencode/small-pickle",
        },
      ]),
    );
  });

  it("says the model list is still arriving while a selected session replays", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Replaying",
      },
    ];
    state.sessions = [
      {
        id: "s1",
        workspaceId: "workspace-t1",
        agentRef: AGENT_REF.opencode,
        status: "running",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    let finishReplay: () => void = () => {};
    const replayed = new Promise<void>((resolve) => {
      finishReplay = resolve;
    });
    // A selected session gets its options from `session/load`, which reports
    // them partway through the stream rather than at its start.
    clientHandlers.loadSession = async function* () {
      await replayed;
      yield {
        type: "session_update" as const,
        update: {
          sessionUpdate: "config_option_update" as const,
          configOptions: state.configOptions,
        },
      };
      yield { type: "completed" as const };
    };
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await user.click(
      await screen.findByRole("button", { name: /选择模型|Select model/ }),
    );
    const menu = await screen.findByRole("menu");
    // The replay seeds an empty option set before the agent reports the real
    // one, which must not be mistaken for a settled "no models" answer.
    await waitFor(() =>
      expect(within(menu).getByText(/加载中|Loading/)).toBeInTheDocument(),
    );
    expect(
      within(menu).queryByText(/未提供可选模型|offers no model choice/),
    ).toBeNull();

    finishReplay();

    expect(
      await screen.findByRole("menuitem", { name: "Small Pickle" }),
    ).toBeInTheDocument();
  });

  it("still reports an agent that offers no model choice", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.configOptions = [];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectProject("p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await user.click(
      await screen.findByRole("button", { name: /选择模型|Select model/ }),
    );
    const menu = await screen.findByRole("menu");

    await waitFor(() =>
      expect(
        within(menu).getByText(/未提供可选模型|offers no model choice/),
      ).toBeInTheDocument(),
    );
    expect(within(menu).queryByText(/加载中|Loading/)).toBeNull();
  });

  /**
   * Builds a client whose discovery reports Claude's own models, so a switch can be
   * observed offering the incoming CLI's list rather than the outgoing one's.
   */
  function createSwitchTargetClient(
    state: ReturnType<typeof createFixtureState>,
    beforeSwitch: () => Promise<void> = async () => {},
  ) {
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    const switched: SwitchSessionAgentRequest[] = [];
    const prompted: string[] = [];
    const clientHandlers: TestHandlers = {
      ...baseClientHandlers,
      promptSession: (request, options) => {
        prompted.push(request.sessionId);
        return baseClient.session.prompt(request, options);
      },
      switchSessionAgent: async (request, options) => {
        switched.push(request);
        await beforeSwitch();
        return baseClient.session.switchAgent(request, options);
      },
      discoverAgent: async (request, options) => {
        const response = await baseClient.agentRuntime.discover(
          request,
          options,
        );
        if (request.agentRef !== AGENT_REF.claude) return response;
        return {
          ...response,
          models: [
            { id: "claude/sonnet", displayName: "Sonnet", default: true },
            { id: "claude/haiku", displayName: "Haiku", default: false },
          ],
        };
      },
    };
    const client = createTestClient(clientHandlers);
    return { client, handlers: clientHandlers, switched, prompted };
  }

  /** Seeds one running session on OpenCode under a worktree task. */
  function seedSwitchableSession(state: ReturnType<typeof createFixtureState>) {
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Switch agent",
      },
    ];
    state.sessions = [
      {
        id: "s1",
        workspaceId: "workspace-t1",
        agentRef: AGENT_REF.opencode,
        status: "running",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
  }

  it("offers the incoming agent's models without rebinding the session yet", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedSwitchableSession(state);
    const { client, switched } = createSwitchTargetClient(state);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await user.click(
      await screen.findByRole("button", { name: /选择模型|Select model/ }),
    );
    await user.click(
      await screen.findByRole("menuitem", { name: "Claude Code" }),
    );

    // Picking a CLI is only half the decision, so the menu is still open on the
    // models that CLI actually offers rather than the ones it replaced. Those
    // come from discovery, which leaves the conversation's own agent running.
    const menu = await screen.findByRole("menu");
    expect(
      await within(menu).findByRole("menuitem", { name: "Haiku" }),
    ).toBeInTheDocument();
    expect(
      within(menu).queryByRole("menuitem", { name: "Small Pickle" }),
    ).toBeNull();
    // Rebinding here would tear down an agent that may be mid-reply, so nothing
    // is asked of the backend until the next message carries the move.
    expect(switched).toEqual([]);
    expect(state.sessions[0]?.agentRef).toBe(AGENT_REF.opencode);
  });

  it("commits a recorded agent move and retains its setup timing across session navigation", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedSwitchableSession(state);
    state.sessions.push({
      ...state.sessions[0]!,
      id: "s2",
      title: "Other session",
    });
    let finishSwitch: () => void = () => {};
    const switching = new Promise<void>((resolve) => {
      finishSwitch = resolve;
    });
    const { client, switched } = createSwitchTargetClient(
      state,
      () => switching,
    );
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );
    await user.click(
      await screen.findByRole("button", { name: /选择模型|Select model/ }),
    );
    await user.click(
      await screen.findByRole("menuitem", { name: "Claude Code" }),
    );
    await user.keyboard("{Escape}");

    await user.type(await screen.findByRole("textbox"), "hello");
    await user.keyboard("{Enter}");

    expect(
      await screen.findByRole("status", {
        name: /正在建立 Agent 会话|Establishing Agent session/,
      }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("status", {
        name: /助手正在运行|Assistant is working/,
      }),
    ).toBeNull();

    finishSwitch();

    await waitFor(() =>
      expect(state.sessions[0]?.agentRef).toBe(AGENT_REF.claude),
    );
    expect(
      screen.getByRole("status", {
        name: /Agent 会话已建立|Agent session established/,
      }),
    ).toHaveTextContent(/用时|Took/);
    expect(switched).toEqual([
      { sessionId: "s1", agentRef: AGENT_REF.claude, model: null },
    ]);

    act(() =>
      useWorkspaceSelectionStore.getState().selectSession("s2", "t1", "p1"),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("status", {
          name: /Agent 会话已建立|Agent session established/,
        }),
      ).toBeNull(),
    );

    act(() =>
      useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1"),
    );
    expect(
      await screen.findByRole("status", {
        name: /Agent 会话已建立|Agent session established/,
      }),
    ).toHaveTextContent(/用时|Took/);
  });

  it("moves a session off an unavailable agent with the next message", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedSwitchableSession(state);
    state.sessions[0]!.agentRef = "ora-space.opencode";
    state.installedPlugins = state.installedPlugins.filter(
      (plugin) => plugin.id !== AGENT_REF.opencode,
    );
    state.agentRuntimeStatuses = state.agentRuntimeStatuses.filter(
      (status) => status.agentRef !== AGENT_REF.opencode,
    );
    const { client, handlers, switched, prompted } =
      createSwitchTargetClient(state);
    handlers.loadSession = async function* (request) {
      if (request.sessionId === "s1") {
        throw new Error("ora-space.opencode is not installed");
      }
      yield { type: "completed" };
    };
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    expect(await screen.findByRole("alert")).toHaveAttribute(
      "data-agent-availability",
      "uninstalled",
    );
    await user.click(
      await screen.findByRole("button", { name: /选择模型|Select model/ }),
    );
    await user.click(
      await screen.findByRole("menuitem", { name: "Claude Code" }),
    );
    await user.keyboard("{Escape}");
    await user.type(await screen.findByRole("textbox"), "hello");
    await user.keyboard("{Enter}");

    await waitFor(() => expect(prompted).toEqual(["s1"]));
    expect(switched).toEqual([
      { sessionId: "s1", agentRef: AGENT_REF.claude, model: null },
    ]);
    expect(state.sessions[0]?.agentRef).toBe(AGENT_REF.claude);
  });

  it("sends without rebinding when the picker returns to the session's own agent", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    seedSwitchableSession(state);
    const { client, switched, prompted } = createSwitchTargetClient(state);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );
    await user.click(
      await screen.findByRole("button", { name: /选择模型|Select model/ }),
    );
    await user.click(
      await screen.findByRole("menuitem", { name: "Claude Code" }),
    );
    // Back to the CLI the conversation was already running on. Nothing was
    // rebound in between, so this is a withdrawn move rather than a second one.
    await user.click(await screen.findByRole("menuitem", { name: "OpenCode" }));
    await user.keyboard("{Escape}");

    await user.type(await screen.findByRole("textbox"), "hello");
    await user.keyboard("{Enter}");

    await waitFor(() => expect(prompted).toEqual(["s1"]));
    // Asking the backend to move a session onto its own agent is refused with
    // `session_agent_unchanged`, which would have failed the message with it.
    expect(switched).toEqual([]);
    expect(state.sessions[0]?.agentRef).toBe(AGENT_REF.opencode);
  });

  it("explains a reopened session's unreported commands until its first turn brings them", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Reopened",
      },
    ];
    state.sessions = [
      {
        id: "s1",
        workspaceId: "workspace-t1",
        agentRef: AGENT_REF.opencode,
        status: "stopped",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    clientHandlers.promptSession = async function* () {
      yield {
        type: "session_update" as const,
        update: {
          sessionUpdate: "available_commands_update" as const,
          availableCommands: [{ name: "review", description: "Review" }],
        },
      };
      yield { type: "completed" as const, stopReason: "end_turn" as const };
    };
    const client = createTestClient(clientHandlers);
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );
    await waitFor(() =>
      expect(chatStore.getState().conversations.s1?.isLoaded).toBe(true),
    );
    const pending = appI18n.t("chat.actionMenu.commandsPending");
    const textarea = await screen.findByRole("textbox");

    await user.type(textarea, "/review");
    expect(await screen.findByText(pending)).toBeVisible();
    expect(textarea.querySelector(".composer-unsupported-command")).toBeNull();

    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(chatStore.getState().conversations.s1).toMatchObject({
        isResponding: false,
        availableCommands: [{ name: "review" }],
      }),
    );

    await user.type(textarea, "/");
    expect(await screen.findByRole("option", { name: /review/ })).toBeVisible();
    expect(screen.queryByText(pending)).not.toBeInTheDocument();
  });

  it("shows a reopened session what its agent offers until the session reports for itself", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Reopened",
      },
    ];
    state.sessions = [
      {
        id: "s1",
        workspaceId: "workspace-t1",
        agentRef: AGENT_REF.opencode,
        status: "stopped",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    state.discoveredCommandsByCli = {
      [AGENT_REF.opencode]: [{ name: "review", description: "Review" }],
    };
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    clientHandlers.promptSession = async function* () {
      yield {
        type: "session_update" as const,
        update: {
          sessionUpdate: "available_commands_update" as const,
          availableCommands: [],
        },
      };
      yield { type: "completed" as const, stopReason: "end_turn" as const };
    };
    const client = createTestClient(clientHandlers);
    const discover = vi.spyOn(client.agentRuntime, "discover");
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );
    const textarea = await screen.findByRole("textbox");
    await waitFor(() =>
      expect(chatStore.getState().conversations.s1?.isLoaded).toBe(true),
    );
    await user.type(textarea, "/");
    expect(await screen.findByRole("option", { name: /review/ })).toBeVisible();
    expect(
      screen.queryByText(appI18n.t("chat.actionMenu.commandsPending")),
    ).not.toBeInTheDocument();
    // The picker and the menu share one discovery, and opening the session asked for nothing else.
    expect(discover).toHaveBeenCalledOnce();
    expect(chatStore.getState().conversations.s1?.availableCommands).toBeNull();

    await user.type(textarea, "mcp hello");
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(chatStore.getState().conversations.s1).toMatchObject({
        isResponding: false,
        availableCommands: [],
      }),
    );
    await user.type(textarea, "/review");
    expect(
      textarea.querySelector("[data-unsupported-command='review']"),
    ).not.toBeNull();
    expect(
      screen.queryByRole("option", { name: /review/ }),
    ).not.toBeInTheDocument();
  });

  it("resumes a session whose history stopped recording", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Broken history",
      },
    ];
    state.sessions = [
      {
        id: "s1",
        workspaceId: "workspace-t1",
        agentRef: AGENT_REF.opencode,
        status: "running",
        title: null,
        historyState: { type: "degraded", reason: "no space left on device" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const banner = await screen.findByRole("alert");
    expect(banner).toHaveTextContent("no space left on device");
    await user.click(
      within(banner).getByRole("button", { name: /恢复记录|Resume history/ }),
    );

    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(state.sessions[0]?.historyState).toEqual({ type: "writable" });
  });

  it("recovers a failed editor through the real sidebar without remounting normal selections", async () => {
    await act(() => appI18n.changeLanguage("en-US"));
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const updateDraft = vi.fn(workflowHandlers(state).updateDraft);
    const client = createTestClient({
      ...createFixtureHandlers(state),
      updateDraft,
    });
    const healthy = await client.workflow.create({
      name: "Opening workflow",
      graph: JSON.stringify({
        nodes: [
          {
            id: "start-a",
            type: "workflow",
            position: { x: 0, y: 0 },
            data: { kind: "start", title: "Opening start" },
          },
        ],
        edges: [],
      }),
    });
    const otherHealthy = await client.workflow.create({
      name: "Other healthy workflow",
      graph: JSON.stringify({
        nodes: [
          {
            id: "start-c",
            type: "workflow",
            position: { x: 0, y: 0 },
            data: { kind: "start", title: "Other healthy start" },
          },
        ],
        edges: [],
      }),
    });
    const malformedGraph = JSON.stringify({
      nodes: [
        {
          id: "condition-b",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "condition", title: "Broken condition", cases: {} },
        },
      ],
      edges: [],
    });
    const broken = await client.workflow.create({
      name: "Broken workflow",
      graph: malformedGraph,
    });
    const published = await client.workflow.publish({
      workflowId: broken.workflow.id,
      version: "frozen-invalid-configuration",
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useWorkflowEditorStore
      .getState()
      .setSelectedWorkflowId(healthy.workflow.id);
    useUiStore.setState({ workflowEditorOpen: true, sidebarCollapsed: false });
    const onCaughtError = vi.fn();
    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceSidebar
                user={{ name: "Eric", email: "eric@ora.test" }}
              />
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
      { onCaughtError },
    );

    expect(await screen.findByText("Opening start")).toBeInTheDocument();
    const initialActions = useWorkflowEditorStore.getState().actions;
    expect(initialActions).not.toBeNull();
    await user.click(
      screen.getByRole("button", { name: "Other healthy workflow" }),
    );
    expect(await screen.findByText("Other healthy start")).toBeInTheDocument();
    expect(useWorkflowEditorStore.getState().selectedWorkflowId).toBe(
      otherHealthy.workflow.id,
    );
    expect(
      updateDraft.mock.calls.map(([request]) => request.workflowId),
    ).toContain(healthy.workflow.id);
    expect(useWorkflowEditorStore.getState().actions).toBe(initialActions);

    await user.click(screen.getByRole("button", { name: "Broken workflow" }));
    expect(
      await screen.findByText("Unable to display this workflow"),
    ).toBeInTheDocument();
    expect(onCaughtError).toHaveBeenCalled();
    expect(useWorkflowEditorStore.getState().actions).toBeNull();
    expect(
      screen.getByRole("button", { name: "Create or import workflow" }),
    ).toBeDisabled();
    const healthyRow = screen.getByRole("button", { name: "Opening workflow" });
    expect(healthyRow).toBeEnabled();

    await user.click(healthyRow);
    expect(await screen.findByText("Opening start")).toBeInTheDocument();
    expect(
      screen.queryByText("Unable to display this workflow"),
    ).not.toBeInTheDocument();
    expect(useWorkflowEditorStore.getState().actions).not.toBeNull();
    expect(
      screen.getByRole("button", { name: "Create or import workflow" }),
    ).toBeEnabled();
    expect(
      await client.workflow.getDraft({ workflowId: broken.workflow.id }),
    ).toEqual({
      snapshot: broken.draft,
    });
    expect(
      await client.workflow.getVersion({
        workflowId: broken.workflow.id,
        version: published.snapshot.version,
      }),
    ).toEqual(published);
  });

  it("renders the workflow editor in place of chat when the editor is open", async () => {
    await act(() => appI18n.changeLanguage("zh-CN"));
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useUiStore.setState({ workflowEditorOpen: true });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    expect(
      await screen.findByRole("button", {
        name: /^(导出|Export)$/,
      }),
    ).toBeInTheDocument();
    expect(
      screen.queryByLabelText(/给 Ora 的消息|Message to Ora/),
    ).not.toBeInTheDocument();
  });

  function editFixture() {
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Branch reload",
      },
    ];
    state.sessions = [
      {
        id: "s1",
        workspaceId: "workspace-t1",
        agentRef: AGENT_REF.opencode,
        status: "running",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    return state;
  }
  it("uses the original protected name in the header of a migrated edit", async () => {
    const state = editFixture();

    const root = {
      ...state.sessions[0]!,
      title: "Root name",
      manualTitle: "Root name",
    };
    state.sessions = [
      root,
      {
        ...root,
        id: "edited",
        entryId: root.id,
        forkKind: "edit",
        editAccepted: true,
        title: "Legacy name",
        manualTitle: "Legacy name",
      },
    ];
    const client = createTestClient(createFixtureHandlers(state));
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectSession("edited", "t1", "p1");
    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    expect(await screen.findByText("Root name")).toBeInTheDocument();
    expect(screen.queryByText("Legacy name")).toBeNull();
  });

  it("rechecks unfinished edits and keeps the original branch source on reopen", async () => {
    const state = editFixture();
    const root = state.sessions[0]!;
    state.sessions = [
      { ...root, title: "Source A" },
      {
        ...root,
        id: "branch",
        forkKind: "after_turn",
        parentSessionId: root.id,
      },
      {
        ...root,
        id: "edited",
        forkKind: "edit",
        entryId: "branch",
        parentSessionId: "branch",
        editAccepted: true,
      },
      {
        ...root,
        id: "pending",
        forkKind: "edit",
        entryId: "branch",
        editAccepted: false,
      },
    ];
    const discard = vi.fn(async () => ({ discarded: false }));
    const client = createTestClient({
      ...createFixtureHandlers(state),
      discardUnacceptedBranch: discard,
    });
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectSession("edited", "t1", "p1");
    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await waitFor(() =>
      expect(discard).toHaveBeenCalledWith({ sessionId: "pending" }, undefined),
    );
    await userEvent.click(
      await screen.findByRole("button", { name: /Source A/ }),
    );
    await waitFor(() =>
      expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
        root.id,
      ),
    );
  });
  it("keeps a replacement out of rechecks while its snapshot is loading", async () => {
    const user = userEvent.setup();
    const state = editFixture();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const load = vi.fn(async function* () {
      yield {
        type: "session_update" as const,
        update: {
          sessionUpdate: "user_message_chunk" as const,
          content: { type: "text" as const, text: "same retry" },
        },
        seq: 4,
      };
      yield {
        type: "session_update" as const,
        update: {
          sessionUpdate: "agent_message_chunk" as const,
          content: { type: "text" as const, text: "second reply" },
        },
        seq: 5,
      };
      yield {
        type: "turn_ended" as const,
        stopReason: "end_turn" as const,
        seq: 6,
      };
      yield { type: "completed" as const };
    });

    const child = {
      ...state.sessions[0]!,
      id: "new-edit",
      entryId: "s1",
      editedFromId: "s1",
      forkKind: "edit" as const,
      editAccepted: false,
    };
    let release!: () => void;
    const waiting = new Promise<void>((resolve) => {
      release = resolve;
    });
    const started = vi.fn();
    clientHandlers.loadSession = async function* ({ sessionId }) {
      if (sessionId === child.id) {
        started();
        await waiting;
      }
      yield* load();
    };
    clientHandlers.checkSessionBranchRisk = async () => ({
      workspaceStatus: "clean",
      requiresConfirmation: false,
      hasToolsAfterFork: false,
    });
    clientHandlers.branchSession = async () => ({
      session: child,
      availableCommands: [],
      configOptions: [],
      inheritedModel: null,
      warnings: [],
    });
    const discard = vi.fn(async () => ({ discarded: false }));
    clientHandlers.discardUnacceptedBranch = discard;
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");
    const { container } = render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await user.click(
      await screen.findByRole("button", { name: /编辑并重发|Edit and resend/ }),
    );
    const editor = within(
      container.querySelector<HTMLElement>("[data-inline-edit]")!,
    );
    await user.type(editor.getByRole("textbox"), " modified");
    await user.click(editor.getByRole("button", { name: /重发|Resend/ }));
    try {
      await waitFor(() => expect(started).toHaveBeenCalled());
      expect(
        screen.queryByRole("button", { name: /重新核验|Check again/ }),
      ).toBeNull();
      expect(discard).not.toHaveBeenCalled();
    } finally {
      release();
    }
    await screen.findByText(/消息尚未确认送达|Delivery was not confirmed/);
  });

  it.each([
    { leave: false, risk: true },
    { leave: true, risk: false },
    { leave: true, risk: true },
  ])(
    "restores a failed edit with its error (leave: $leave, risk: $risk)",
    async ({ leave, risk }) => {
      const user = userEvent.setup();
      const state = editFixture();
      const root = state.sessions[0]!;
      state.sessions = [root, { ...root, id: "s2", title: "Other" }];
      let release!: () => void;
      const waiting = new Promise<void>((resolve) => {
        release = resolve;
      });
      const started = vi.fn();
      const client = createTestClient({
        ...createFixtureHandlers(state),
        checkSessionBranchRisk: async () => ({
          workspaceStatus: "clean",
          requiresConfirmation: risk,
          hasToolsAfterFork: risk,
        }),
        branchSession: async () => ({
          session: {
            ...root,
            id: "new-edit",
            entryId: root.id,
            editedFromId: root.id,
            forkKind: "edit" as const,
            editAccepted: false,
          },
          availableCommands: [],
          configOptions: [],
          inheritedModel: null,
          warnings: [],
        }),
        discardUnacceptedBranch: async () => ({ discarded: true }),
        loadSession: async function* ({ sessionId }) {
          if (sessionId === "new-edit") {
            started();
            await waiting;
          }
          yield {
            type: "session_update" as const,
            update: {
              sessionUpdate: "user_message_chunk" as const,
              content: { type: "text" as const, text: "hello" },
            },
            seq: 1,
          };
          yield {
            type: "turn_ended" as const,
            stopReason: "end_turn" as const,
            seq: 2,
          };
          yield { type: "completed" as const };
        },
      });
      const Wrapper = createHookWrapper(
        client,
        createTestQueryClient(),
        createChatStore(client.session),
      );
      const { selectSession } = useWorkspaceSelectionStore.getState();
      selectSession(root.id, "t1", "p1");
      const { container } = render(
        <Wrapper>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <TooltipProvider>
                <WorkspaceView userName="Eric" />
              </TooltipProvider>
            </PlatformProvider>
          </AppI18nProvider>
        </Wrapper>,
      );
      await user.click(
        await screen.findByRole("button", {
          name: /编辑并重发|Edit and resend/,
        }),
      );
      const editor = () =>
        within(container.querySelector<HTMLElement>("[data-inline-edit]")!);
      const textbox = editor().getByRole("textbox");
      // Let the editor place the caret at the end without a second click.
      await waitFor(() => expect(textbox).toHaveFocus());
      await user.keyboard(" modified");
      expect(textbox).toHaveTextContent("hello modified");
      await user.click(editor().getByRole("button", { name: /重发|Resend/ }));
      if (risk)
        await user.click(
          await screen.findByRole("button", {
            name: /^重新生成$|^Regenerate$/,
          }),
        );
      await waitFor(() => expect(started).toHaveBeenCalled());
      if (leave) act(() => selectSession("s2", "t1", "p1"));
      release();
      if (leave) {
        await waitFor(() =>
          expect(container.querySelector("[data-inline-edit]")).toBeNull(),
        );
        act(() => selectSession(root.id, "t1", "p1"));
      }
      expect(
        await screen.findByText(/消息尚未确认送达|Delivery was not confirmed/),
      ).toBeVisible();
      await waitFor(() =>
        expect(
          editor().getByRole("button", { name: /重发|Resend/ }),
        ).toBeEnabled(),
      );
      expect(editor().getByRole("textbox")).toHaveTextContent("hello modified");
    },
  );

  it("reloads history instead of selecting the next turn when editing a failed message without an anchor", async () => {
    const user = userEvent.setup();
    const state = editFixture();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const load = vi.fn(async function* () {
      yield {
        type: "session_update" as const,
        update: {
          sessionUpdate: "user_message_chunk" as const,
          content: { type: "text" as const, text: "same retry" },
        },
        seq: 4,
      };
      yield {
        type: "session_update" as const,
        update: {
          sessionUpdate: "agent_message_chunk" as const,
          content: { type: "text" as const, text: "second reply" },
        },
        seq: 5,
      };
      yield {
        type: "turn_ended" as const,
        stopReason: "end_turn" as const,
        seq: 6,
      };
      yield { type: "completed" as const };
    });
    clientHandlers.loadSession = load;
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useWorkspaceSelectionStore.getState().selectSession("s1", "t1", "p1");
    const { container } = render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceView userName="Eric" />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await waitFor(() =>
      expect(chatStore.getState().conversations.s1?.isLoaded).toBe(true),
    );
    expect(load).toHaveBeenCalledOnce();
    act(() => {
      chatStore.setState((current) => {
        const conversation = current.conversations.s1;
        if (!conversation) throw new Error("expected loaded conversation");
        return {
          conversations: {
            ...current.conversations,
            s1: {
              ...conversation,
              turns: [
                {
                  id: "failed-turn",
                  userMessage: {
                    kind: "message" as const,
                    id: "failed-message",
                    role: "user" as const,
                    content: "same retry",
                    createdAt: 1,
                  },
                  items: [],
                  status: "failed" as const,
                  stopReason: null,
                  error: "connection refused",
                  createdAt: 1,
                },
                ...conversation.turns,
              ],
            },
          },
        };
      });
    });

    const editButtons = await screen.findAllByRole("button", {
      name: /编辑并重发|Edit and resend/,
    });
    expect(editButtons).toHaveLength(2);
    await user.click(editButtons[0]!);

    await waitFor(() => expect(load).toHaveBeenCalledTimes(2));
    expect(container.querySelector("[data-inline-edit]")).toBeNull();
    expect(screen.queryByText("connection refused")).not.toBeInTheDocument();

    const reloadedEditButton = await screen.findByRole("button", {
      name: /编辑并重发|Edit and resend/,
    });
    await user.click(reloadedEditButton);
    const editor = await waitFor(() => {
      const found = container.querySelector("[data-inline-edit]");
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });
    expect(
      within(editor).getByRole("button", { name: /重发|Resend/ }),
    ).toBeInTheDocument();
  });
});

describe("directChatTitle", () => {
  it("normalizes whitespace and takes exactly ten Unicode characters", () => {
    expect(directChatTitle("  你好   workspace mode  ")).toBe("你好 workspa");
  });
});

/** Mirrors the shell's preference repair before a workspace's first send. */
function UpgradedWorkspace() {
  useDefaultAgentAdoption();
  return <WorkspaceView userName="Tester" />;
}

it("sends with the saved v1 agent after upgrade and model selection", async () => {
  localStorage.setItem(
    "ora.settings.v1",
    JSON.stringify({
      version: 1,
      state: {
        settings: { ...DEFAULT_SETTINGS, agentCli: "ora-space.opencode" },
      },
    }),
  );
  await act(async () => {
    await useSettingsStore.persist.rehydrate();
  });
  const state = createFixtureState();
  state.projects = [{ id: "p1", name: "Ora" }];
  const handlers = createFixtureHandlers(state);
  const baseClient = createTestClient(handlers);
  const started: StartSessionRequest[] = [];
  const client = createTestClient({
    ...handlers,
    startSession: async (request, options) => {
      started.push(request);
      return baseClient.session.start(request, options);
    },
  });
  const Wrapper = createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );
  useWorkspaceSelectionStore.getState().selectProject("p1");
  render(
    <Wrapper>
      <AppI18nProvider>
        <PlatformProvider adapter={createStubPlatform()}>
          <TooltipProvider>
            <UpgradedWorkspace />
          </TooltipProvider>
        </PlatformProvider>
      </AppI18nProvider>
    </Wrapper>,
  );
  const user = userEvent.setup();
  await user.click(
    await screen.findByRole("button", { name: /选择模型|Select model/ }),
  );
  await user.click(
    await screen.findByRole("menuitem", { name: "Small Pickle" }),
  );
  await user.keyboard("{Escape}");
  await user.type(await screen.findByRole("textbox"), "hello after upgrade");
  await user.keyboard("{Enter}");
  await waitFor(() =>
    expect(started).toEqual([
      {
        workspaceId: "workspace-p1",
        agentRef: AGENT_REF.opencode,
        model: "opencode/small-pickle",
      },
    ]),
  );
});

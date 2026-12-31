import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createChatStore } from "@ora/chat";
import type {
  LoadSessionEvent,
  PromptSessionEvent,
  PromptSessionRequest,
  Skill,
} from "@ora/contracts";
import { toast, TooltipProvider } from "@ora/ui";
import { beforeEach, expect, it, vi } from "vitest";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { PlatformProvider } from "../../platform";
import { remoteConnectionKeys } from "../../state/data/remote-connections";
import { remoteOperationKeys } from "../../state/data/remote-operations";
import { usePendingAgentStore } from "../../state/stores/pending-agent-store";
import {
  DEFAULT_SETTINGS,
  useSettingsStore,
} from "../../state/stores/settings-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { AGENT_REF } from "../../test/agent-identity";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import {
  agentRuntimeHandlers,
  createAgentRuntimeMemory,
} from "../../test/memory/agent-runtime";
import { agentHandlers, createAgentMemory } from "../../test/memory/agents";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import {
  createRemoteOperationMemory,
  endedCommand,
  newsMetadata,
  remoteOperationHandlers,
  serverCall,
  serverCommand,
} from "../../test/memory/remote-operations";
import {
  addServerProject,
  createRemoteProjectMemory,
  remoteProjectHandlers,
  serverConnection,
} from "../../test/memory/remote-projects";
import {
  createSessionMemory,
  sessionHandlers,
} from "../../test/memory/sessions";
import {
  createSkillMemory,
  skillHandlers,
  type SkillMemoryState,
} from "../../test/memory/skills";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "../../test/memory/workspaces";
import { createStubPlatform } from "../../test/stub-platform";
import { WorkspaceView } from "./workspace-view";

beforeEach(async () => {
  await appI18n.changeLanguage("zh-CN");
  usePendingAgentStore.setState({ selections: {}, switches: {}, models: {} });
  useSettingsStore.setState({
    settings: { ...DEFAULT_SETTINGS, agentCli: AGENT_REF.opencode },
  });
});

function userText(text: string, at: number, meta?: object): LoadSessionEvent {
  return {
    type: "session_update",
    recordedAt: new Date(at * 1000).toISOString(),
    update: {
      sessionUpdate: "user_message_chunk",
      content: { type: "text", text, ...(meta && { _meta: { ...meta } }) },
    },
  };
}

function ended(at: number): LoadSessionEvent {
  return {
    type: "turn_ended",
    stopReason: "end_turn",
    recordedAt: new Date(at * 1000).toISOString(),
  };
}

/** Opens the session of a project on a server that has one recorded turn with a running command. */
async function openSession(
  overrides: TestHandlers = {},
  skills: Partial<SkillMemoryState> = {},
  resolveWorkspaceCwd?: (workspaceId: string) => Promise<string>,
) {
  const state = {
    ...createWorkspaceMemory(),
    ...createSessionMemory(),
    ...createAgentRuntimeMemory(),
    ...createPluginMemory(),
    ...createAgentMemory(),
    ...createSkillMemory(),
    ...skills,
    ...createWorkflowMemory(),
    remote: createRemoteProjectMemory(),
    remoteOperations: createRemoteOperationMemory(),
  };
  addServerProject(state, "server", "/srv/app");
  state.sessions = [
    {
      id: "session-1",
      workspaceId: "workspace-server",
      agentRef: AGENT_REF.opencode,
      status: "running",
      title: null,
      historyState: { type: "writable" },
      mcpSelection: { mode: "automatic" },
    },
  ];
  state.remoteOperations.answer.operations = [serverCommand()];
  const card = serverCall({ operation: serverCommand() });
  const recorded: LoadSessionEvent[] = [
    userText("test it", 1),
    {
      type: "session_update",
      recordedAt: new Date(2000).toISOString(),
      update: {
        sessionUpdate: "tool_call",
        toolCallId: card.id,
        title: card.title,
        kind: "execute",
        status: "completed",
        _meta: card.metadata as Record<string, unknown>,
      },
    },
    ended(3),
  ];
  const client = createTestClient({
    ...workspaceHandlers(state),
    ...sessionHandlers(state),
    ...agentRuntimeHandlers(state),
    ...pluginHandlers(state),
    ...agentHandlers(state),
    ...skillHandlers(state),
    ...workflowHandlers(state),
    ...remoteProjectHandlers(state),
    ...remoteOperationHandlers(state),
    loadSession: async function* () {
      yield* recorded;
      yield { type: "completed" };
    },
    ...overrides,
  });
  const chatStore = createChatStore(client.session);
  const stub = createStubPlatform();
  const platform = {
    ...stub,
    locationActions: {
      ...stub.locationActions,
      ...(resolveWorkspaceCwd && { resolveWorkspaceCwd }),
    },
  };
  const queryClient = createTestQueryClient();
  const Wrapper = createHookWrapper(client, queryClient, chatStore);
  useWorkspaceSelectionStore
    .getState()
    .selectSessionBeforeTask("session-1", "server");
  const { container } = render(
    <Wrapper>
      <AppI18nProvider>
        <PlatformProvider adapter={platform}>
          <TooltipProvider>
            <WorkspaceView userName="Eric" />
          </TooltipProvider>
        </PlatformProvider>
      </AppI18nProvider>
    </Wrapper>,
  );
  await screen.findByText("test it");
  /** Reads the operations and connections again, as after the host's announcement. */
  const announce = () =>
    act(async () => {
      await queryClient.invalidateQueries({
        queryKey: remoteOperationKeys.all,
      });
      await queryClient.invalidateQueries({
        queryKey: remoteConnectionKeys.all,
      });
    });
  return {
    announce,
    chatStore,
    container,
    remote: state.remote,
    memory: state.remoteOperations,
    recorded,
  };
}

it("shows the turn in which Ora passed a result on, without a message of the user", async () => {
  const session = await openSession();
  session.recorded.push(
    userText("[Ora] it ended", 9, newsMetadata(endedCommand(), "all passed")),
    ended(10),
  );
  session.memory.answer.operations = [endedCommand()];
  await session.announce();
  await act(() => session.chatStore.getState().followTurns("session-1"));
  await waitFor(() =>
    expect(session.container.querySelectorAll("[data-host-note]")).toHaveLength(
      1,
    ),
  );
  expect(screen.queryByText("[Ora] it ended")).toBeNull();
  expect(
    session.container.querySelectorAll("[data-turn-user] .group\\/message"),
  ).toHaveLength(1);
});

it("lets the user make the agent go on when it waits for them", async () => {
  const session = await openSession();
  expect(screen.queryByRole("button", { name: "让 Agent 继续" })).toBeNull();
  session.memory.answer = {
    ...session.memory.answer,
    operations: [endedCommand()],
    skillLoads: [],
    waitsForUser: true,
  };
  await session.announce();
  const goOn = await screen.findByRole("button", { name: "让 Agent 继续" });
  await userEvent.setup().click(goOn);
  await waitFor(() => expect(goOn).not.toBeInTheDocument());
  expect(session.memory.continued).toEqual(["session-1"]);
});

it("warns about unknown outcomes until the agent knows, and leads to their cards", async () => {
  const session = await openSession();
  const lost = endedCommand({
    state: { kind: "unknown", cause: "recordDamaged" },
    mayRun: true,
  });
  session.memory.answer = {
    ...session.memory.answer,
    operations: [lost],
    untoldUnknown: [lost.id],
  };
  await session.announce();
  const warning = await screen.findByRole("alert");
  expect(warning).toHaveTextContent("“server-b”上有 1 个操作结果未知");
  expect(warning).toHaveTextContent(
    "服务器上的记录已损坏 · 后台 · 可能仍在运行",
  );
  await userEvent
    .setup()
    .click(within(warning).getByRole("button", { name: "make test" }));

  session.memory.answer = { ...session.memory.answer, untoldUnknown: [] };
  await session.announce();
  await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
});

it("says what does not work on a server that is connected", async () => {
  const session = await openSession();
  session.memory.answer = {
    ...session.memory.answer,
    checkProblem: "disk error",
    instructionsProblem: {
      kind: "permissionDenied",
      path: "/srv/app/AGENTS.md",
    },
    toolsMissed: true,
  };
  await session.announce();
  expect(await screen.findByText(/已经连上“server-b”/)).toHaveTextContent(
    "disk error",
  );
  expect(
    screen.getByText(/读不到“server-b”上项目的 AGENTS.md/),
  ).toHaveTextContent("没有权限读取 /srv/app/AGENTS.md");
  expect(screen.getByText(/Agent 没有连上 Ora 的工具/)).toHaveTextContent(
    "server-b",
  );
});

it("says that the server was deleted, and sends nothing to its session any more", async () => {
  const user = userEvent.setup();
  const prompted = vi.fn();
  const session = await openSession({
    promptSession: async function* (): AsyncGenerator<PromptSessionEvent> {
      prompted();
      yield { type: "completed", stopReason: "end_turn" };
    },
  });
  session.remote.connections = [];
  session.memory.answer = { ...session.memory.answer, operations: [] };
  await session.announce();
  await waitFor(() =>
    expect(
      session.container.querySelector('[data-machine="deleted"]'),
    ).toHaveTextContent("服务器已删除"),
  );
  expect(screen.getByText("test it")).toBeVisible();

  await user.type(screen.getByRole("textbox"), "go on");
  await user.click(screen.getByRole("button", { name: "发送消息" }));
  expect(
    await screen.findByText(
      "这个项目的服务器连接已删除。会话记录还能查看，但不能再对话。",
    ),
  ).toBeVisible();
  expect(prompted).not.toHaveBeenCalled();
  // What was typed is kept for the session, and the next test types into the same one.
  await user.clear(screen.getByRole("textbox"));
});

it("says so when a turn could not be stopped, and lets it go on", async () => {
  let finish = () => {};
  const finished = new Promise<void>((resolve) => (finish = resolve));
  let isClosed = false;
  const session = await openSession({
    promptSession: async function* (): AsyncGenerator<PromptSessionEvent> {
      try {
        yield {
          type: "session_update",
          update: {
            sessionUpdate: "agent_message_chunk",
            content: { type: "text", text: "working" },
          },
        };
        await finished;
        yield { type: "completed", stopReason: "end_turn" };
      } catch (error) {
        isClosed = true;
        throw error;
      }
    },
    cancelSessionPrompt: async () => {
      throw new Error("unreachable");
    },
  });
  const failed = vi.spyOn(toast, "error");
  let sending: Promise<void> | undefined;
  act(() => {
    sending = session.chatStore
      .getState()
      .sendMessage({ oraSessionId: "session-1", text: "go" });
  });
  await screen.findByText("working");
  await userEvent
    .setup()
    .click(screen.getByRole("button", { name: "停止生成" }));
  await waitFor(() =>
    expect(failed).toHaveBeenCalledWith(
      "没有停下来，Agent 和服务器上的命令仍在继续",
      expect.anything(),
    ),
  );
  failed.mockRestore();
  const last = () =>
    session.chatStore.getState().conversations["session-1"]?.turns.at(-1);
  expect(last()?.status).toBe("streaming");
  finish();
  await act(async () => sending);
  expect([last()?.status, isClosed]).toEqual(["completed", false]);
});

it("asks the backend to stop a turn, so that its commands are stopped too", async () => {
  let isStopped = false;
  let stop = () => {};
  const stopped = new Promise<void>((resolve) => (stop = resolve));
  const session = await openSession({
    promptSession: async function* (): AsyncGenerator<PromptSessionEvent> {
      yield {
        type: "session_update",
        update: {
          sessionUpdate: "agent_message_chunk",
          content: { type: "text", text: "working" },
        },
      };
      await stopped;
      yield { type: "completed", stopReason: "cancelled" };
    },
    cancelSessionPrompt: async () => {
      isStopped = true;
      stop();
      return {};
    },
  });
  let sending: Promise<void> | undefined;
  act(() => {
    sending = session.chatStore
      .getState()
      .sendMessage({ oraSessionId: "session-1", text: "go" });
  });
  await screen.findByText("working");
  await userEvent
    .setup()
    .click(screen.getByRole("button", { name: "停止生成" }));
  await act(async () => sending);
  expect(isStopped).toBe(true);
  const turns = session.chatStore.getState().conversations["session-1"]?.turns;
  expect(turns?.at(-1)?.status).toBe("cancelled");
});

it("lists what runs in the background, shows its output, its card, and stops it", async () => {
  const user = userEvent.setup();
  const session = await openSession();
  session.memory.output = {
    kind: "kept",
    stdout: { text: "42 passed", isCut: true },
    stderr: { text: "", isCut: false },
  };
  // Opening the side panel mounts the chat anew.
  const button = () => screen.getByRole("button", { name: /后台任务/ });
  expect(await screen.findByLabelText("1 个仍在运行")).toHaveTextContent("1");
  await user.click(button());
  const panel = await screen.findByRole("region", { name: "后台任务" });
  expect(within(panel).queryByRole("region", { name: "输出" })).toBeNull();

  const task = within(panel).getByRole("button", { name: /make test/ });
  expect(task).toHaveTextContent(/仍在运行.*server-b/);
  await user.click(task);
  const output = within(panel).getByRole("region", { name: "输出" });
  expect(await within(output).findByText("42 passed")).toBeVisible();
  expect(within(output).getByText(/前面的内容已省略/)).toBeVisible();
  await user.click(within(output).getByRole("button", { name: "关闭输出" }));
  expect(within(panel).queryByRole("region", { name: "输出" })).toBeNull();

  const scrollIntoView = vi.spyOn(Element.prototype, "scrollIntoView");
  await user.click(within(panel).getByRole("button", { name: "在聊天中定位" }));
  await waitFor(() => expect(scrollIntoView).toHaveBeenCalled());
  expect(scrollIntoView.mock.contexts.at(-1)).toHaveTextContent("make test");
  scrollIntoView.mockRestore();

  await user.click(within(panel).getByRole("button", { name: "停止" }));
  await waitFor(() => expect(task).toHaveTextContent("等待停止"));
  expect(session.memory.stops).toEqual([
    { operationId: "operation-1", also: [] },
  ]);
  // It counts until its end is confirmed.
  expect(within(button()).getByLabelText("1 个仍在运行")).toBeVisible();

  session.memory.answer.operations = [endedCommand()];
  await session.announce();
  await waitFor(() =>
    expect(within(button()).queryByLabelText(/仍在运行/)).toBeNull(),
  );
  expect(within(panel).queryByRole("button", { name: "停止" })).toBeNull();
  await user.click(button());
  expect(screen.queryByRole("region", { name: "后台任务" })).toBeNull();
});

it("keeps the button on the line right above the composer, and no room for notices without any", async () => {
  await openSession();
  const button = await screen.findByRole("button", { name: /后台任务/ });
  const information = screen.getByRole("button", { name: "会话信息 / 诊断" });
  expect(information.parentElement).toContainElement(button);
  expect(document.querySelector('[data-slot="chat-trailing"]')).toBeNull();
});

it("lets the user end what a command left behind, one uncertain process at a time", async () => {
  const user = userEvent.setup();
  const session = await openSession();
  const left = { pid: 7, startTicks: 70, commandLine: "server --port 1" };
  session.memory.answer.operations = [
    endedCommand({ mayRun: true, processes: [{ ...left, certain: false }] }),
  ];
  await session.announce();
  await user.click(await screen.findByRole("button", { name: /后台任务/ }));
  const panel = await screen.findByRole("region", { name: "后台任务" });
  expect(within(panel).getByText(/留下 1 个仍在运行的进程/)).toBeVisible();
  await user.click(within(panel).getByRole("button", { name: "也结束" }));
  await waitFor(() =>
    expect(session.memory.stops).toEqual([
      { operationId: "operation-1", also: [{ pid: 7, startTicks: 70 }] },
    ]),
  );
});

it("counts a command that the lost connection took from the agent, and confirms neither it nor its card", async () => {
  const session = await openSession();
  const command = serverCommand({
    subject: {
      kind: "command",
      command: "make test",
      directory: "/srv/app",
      background: false,
    },
    createdAt: Date.now(),
  });
  session.memory.answer = { ...session.memory.answer, operations: [command] };
  await session.announce();
  const card = () => screen.getByText("make test").closest("button, div");
  await waitFor(() => expect(screen.queryByLabelText(/仍在运行/)).toBeNull());
  expect(screen.queryByText(/状态未确认/)).toBeNull();

  session.memory.answer = {
    ...session.memory.answer,
    handedOver: [command.id],
  };
  session.remote.connections = [
    serverConnection({ state: { kind: "disconnected" } }),
  ];
  await session.announce();
  expect(await screen.findByLabelText("1 个仍在运行")).toBeVisible();
  expect(screen.getByRole("button", { name: /后台任务/ })).toHaveTextContent(
    "状态未确认",
  );
  expect(card()).toHaveTextContent("状态未确认");

  session.remote.connections = [serverConnection()];
  await session.announce();
  await waitFor(() => expect(screen.queryByText(/状态未确认/)).toBeNull());
  expect(screen.getByLabelText("1 个仍在运行")).toBeVisible();
});

it("never asks this computer for the directory of a project on a server", async () => {
  const resolve = vi.fn(async () => "/ws/project");
  const session = await openSession({}, {}, resolve);
  await session.announce();
  expect(resolve).not.toHaveBeenCalled();
});

it("lists a command whose record nobody can read, so that it can be stopped", async () => {
  const user = userEvent.setup();
  const session = await openSession();
  session.memory.answer.operations = [
    serverCommand({
      subject: {
        kind: "command",
        command: "",
        directory: "/",
        background: true,
      },
      processes: [
        { pid: 7, startTicks: 70, commandLine: "server", certain: true },
      ],
    }),
  ];
  await session.announce();
  await user.click(await screen.findByRole("button", { name: /后台任务/ }));
  const panel = await screen.findByRole("region", { name: "后台任务" });
  expect(within(panel).getByText("命令内容不可读")).toBeVisible();
  expect(within(panel).getByRole("button", { name: "停止" })).toBeEnabled();
});

it("keeps the list while the server is away, and stops a command later", async () => {
  const user = userEvent.setup();
  const session = await openSession();
  session.remote.connections = [
    serverConnection({ state: { kind: "disconnected" } }),
  ];
  session.memory.output = { kind: "unreachable" };
  await session.announce();
  await user.click(await screen.findByRole("button", { name: /后台任务/ }));
  const panel = await screen.findByRole("region", { name: "后台任务" });
  expect(within(panel).getByText(/下面是断开前的状态/)).toBeVisible();
  expect(within(panel).getByText(/^仍在运行 · .*状态未确认/)).toBeVisible();
  expect(screen.getByLabelText("1 个仍在运行")).toBeVisible();

  await user.click(within(panel).getByRole("button", { name: "停止" }));
  expect(
    await within(panel).findByText("连上服务器后会停止它。"),
  ).toBeVisible();
  expect(screen.getByLabelText("1 个仍在运行")).toBeVisible();

  await user.click(within(panel).getByRole("button", { name: /make test/ }));
  expect(await within(panel).findByText(/读不到输出/)).toBeVisible();
});

it("offers the skills of Ora and says why some cannot be used on the server", async () => {
  const skill = (name: string): Skill => ({
    id: `id-${name}`,
    namespace: "local",
    name,
    description: `Does ${name}`,
    source: { kind: "local" },
    availability: "available",
  });
  const prompts: PromptSessionRequest[] = [];
  await openSession(
    {
      promptSession: async function* (request) {
        prompts.push(request);
        yield { type: "completed", stopReason: "end_turn" };
      },
    },
    {
      skills: [skill("large"), skill("locked"), skill("review")],
      serverExclusions: {
        "id-large": "too_large",
        "id-locked": "unreadable",
      },
    },
  );
  const user = userEvent.setup();
  await user.type(screen.getByRole("textbox"), "/");
  const menu = within(await screen.findByRole("listbox", { name: "快捷操作" }));
  await waitFor(() =>
    expect(menu.getByRole("option", { name: "large" })).toHaveAttribute(
      "aria-disabled",
      "true",
    ),
  );
  expect(menu.getByRole("option", { name: "large" })).toHaveTextContent(
    "不能用于服务器：超过 20 MiB",
  );
  const locked = menu.getByRole("option", { name: "locked" });
  expect(locked).toHaveAttribute("aria-disabled", "true");
  expect(locked).toHaveTextContent("不能用于服务器：现在读不到它的目录");
  expect(menu.getByText(/请先导入 Ora，或在消息里写明路径/)).toBeVisible();
  await user.click(menu.getByRole("option", { name: "large" }));
  expect(screen.getByRole("textbox")).not.toHaveTextContent("large");

  await user.click(menu.getByRole("option", { name: "review" }));
  await user.click(screen.getByRole("button", { name: "发送消息" }));
  await waitFor(() => expect(prompts).toHaveLength(1));
  expect(prompts[0]?.selectedSkills).toEqual([
    { skillId: "id-review", name: "review" },
  ]);
});

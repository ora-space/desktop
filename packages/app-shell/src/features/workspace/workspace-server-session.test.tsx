import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createChatStore } from "@ora/chat";
import type { LoadSessionEvent, PromptSessionEvent } from "@ora/contracts";
import { TooltipProvider } from "@ora/ui";
import { beforeEach, expect, it } from "vitest";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { PlatformProvider } from "../../platform";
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
} from "../../test/memory/remote-projects";
import {
  createSessionMemory,
  sessionHandlers,
} from "../../test/memory/sessions";
import { createSkillMemory, skillHandlers } from "../../test/memory/skills";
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
async function openSession(overrides: TestHandlers = {}) {
  const state = {
    ...createWorkspaceMemory(),
    ...createSessionMemory(),
    ...createAgentRuntimeMemory(),
    ...createPluginMemory(),
    ...createAgentMemory(),
    ...createSkillMemory(),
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
  const queryClient = createTestQueryClient();
  const Wrapper = createHookWrapper(client, queryClient, chatStore);
  useWorkspaceSelectionStore
    .getState()
    .selectSessionBeforeTask("session-1", "server");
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
  await screen.findByText("test it");
  /** Reads the operations again, as after the host's announcement. */
  const announce = () =>
    act(() =>
      queryClient.invalidateQueries({ queryKey: remoteOperationKeys.all }),
    );
  return {
    announce,
    chatStore,
    container,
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
    instructionsProblem: "permission denied",
  };
  await session.announce();
  expect(await screen.findByText(/已经连上“server-b”/)).toHaveTextContent(
    "disk error",
  );
  expect(
    screen.getByText(/读不到“server-b”上项目的 AGENTS.md/),
  ).toHaveTextContent("permission denied");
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

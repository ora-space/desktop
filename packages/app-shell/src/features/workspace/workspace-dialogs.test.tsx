import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Toaster, TooltipProvider } from "@ora/ui";
import { PlatformProvider } from "../../platform";
import { describe, expect, it, beforeEach, vi } from "vitest";
import { AppI18nProvider } from "../../i18n/i18n";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createStubPlatform } from "../../test/stub-platform";
import { createChatStore } from "@ora/chat";
import {
  RemoteContractError,
  type ContractsClient,
  type Session,
} from "@ora/contracts";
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
  createWorkflowRunMemory,
  workflowRunHandlers,
} from "../../test/memory/workflow-runs";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import {
  createRemoteOperationMemory,
  remoteOperationHandlers,
  serverCommand,
} from "../../test/memory/remote-operations";
import { addServerProject } from "../../test/memory/remote-projects";
import "../../i18n/i18n-instance";
import { useUiStore } from "../../state/stores/ui-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { useDraftSessionsStore } from "../../state/stores/draft-sessions-store";
import { WorkspaceDialogs } from "./workspace-dialogs";
import { AGENT_REF } from "../../test/agent-identity";

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return {
    ...createWorkspaceMemory(),
    ...createSessionMemory(),
    ...createWorkflowRunMemory(),
    ...createWorkflowMemory(),
    remoteOperations: createRemoteOperationMemory(),
  };
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    ...workspaceHandlers(state),
    ...sessionHandlers(state),
    ...workflowRunHandlers(state),
    ...workflowHandlers(state),
    ...remoteOperationHandlers(state),
  };
}

beforeEach(() => {
  useUiStore.getState().setDialog(null);
  useUiStore.getState().setDeleteTarget(null);
  useWorkspaceSelectionStore.getState().clearSelection();
  useDraftSessionsStore.getState().clear();
});

describe("WorkspaceDialogs delete confirmation", () => {
  it("wraps an unbroken name inside the delete dialog", () => {
    const name = "q".repeat(80);
    const state = createFixtureState();
    const client = createTestClient(createFixtureHandlers(state));
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useUiStore.getState().setDeleteTarget({
      kind: "project",
      id: "p1",
      name,
      sessionIds: [],
    });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const title = screen.getByRole("heading", { name: new RegExp(name) });
    expect(title.className).toContain("wrap-break-word");
    expect(title.className).toContain("min-w-0");
    expect(title.className).toContain("w-full");
  });
});

describe("WorkspaceDialogs for a project on a server", () => {
  /** Opens the dialogs with one server project; `keptAgentDirectory` is what deleting reports. */
  function renderForServer(
    keptAgentDirectory?: string,
    prepare: (state: FixtureState) => void = () => {},
  ) {
    const state = createFixtureState();
    prepare(state);
    addServerProject(state, "p1", "/data/app");
    const client = createTestClient({
      ...createFixtureHandlers(state),
      listRemoteConnections: async () => ({ connections: [], drafts: [] }),
      deleteProject: async ({ projectId }) => ({
        projectId,
        keptAgentDirectory,
      }),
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
              <WorkspaceDialogs />
              <Toaster />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );
  }

  it("says that the server keeps its files, and where the Agent left some here", async () => {
    useUiStore.getState().setDeleteTarget({
      kind: "project",
      id: "p1",
      name: "app",
      sessionIds: [],
    });
    renderForServer("/home/me/.ora/agents/p1");

    expect(
      await screen.findByText(/服务器上的项目文件（\/data\/app）不会删除/),
    ).toBeInTheDocument();
    await userEvent.setup().click(screen.getByRole("button", { name: "删除" }));

    expect(
      await screen.findByText("/home/me/.ora/agents/p1"),
    ).toBeInTheDocument();
  });

  it("names the commands that a deletion ends, and that this may be later", async () => {
    useUiStore.getState().setDeleteTarget({
      kind: "project",
      id: "p1",
      name: "app",
      sessionIds: ["session-1"],
    });
    renderForServer(undefined, ({ remoteOperations }) => {
      remoteOperations.answer.operations = [serverCommand()];
      remoteOperations.isCertain = false;
    });

    expect(await screen.findByText("make test")).toBeInTheDocument();
    expect(
      screen.getByText(/无法确认这些命令是否仍在运行/),
    ).toBeInTheDocument();
    expect(screen.getByText(/下次连上服务器时会终止它们/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "删除" })).toBeEnabled();
  });

  it("offers no server while adding a project, because servers cannot be added yet", () => {
    useUiStore.getState().setDialog({ kind: "project" });
    renderForServer();

    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(screen.queryByText("SSH 服务器")).toBeNull();
  });
});

describe("WorkspaceDialogs project creation", () => {
  it.each([
    ["C:\\workspace\\ora", "ora"],
    ["/workspace/ora/", "ora"],
  ])("derives the project name from %s", async (rootPath, expectedName) => {
    const user = userEvent.setup();
    const state = createFixtureState();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      chatStore,
    );
    useUiStore.getState().setDialog({ kind: "project" });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    expect(screen.queryByLabelText(/项目名称|Project name/)).toBeNull();
    expect(
      screen.queryByText(
        /将代码仓库连接到 Ora 工作区|Connect a repository to the Ora workspace/,
      ),
    ).toBeNull();
    await user.type(
      screen.getByLabelText(/项目文件夹|Project folder/),
      rootPath,
    );
    await user.click(
      screen.getByRole("button", { name: /添加项目|Add project/ }),
    );

    await waitFor(() => {
      expect(state.projects).toEqual([
        {
          id: "p1",
          name: expectedName,
        },
      ]);
      expect(useUiStore.getState().dialog).toBeNull();
    });
    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: "p1",
      taskId: null,
      sessionId: null,
      workflowRunId: null,
    });
    expect(useWorkspaceSelectionStore.getState().selection.draftId).toEqual(
      expect.any(String),
    );
  });

  it("keeps the dialog open with the host's reason when it rejects the folder", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    const requestedPaths: string[] = [];
    const client: ContractsClient = createTestClient({
      ...createFixtureHandlers(state),
      createProject: async (request) => {
        requestedPaths.push(request.mainWorkspacePath);
        throw new RemoteContractError(
          {
            code: "project_workspace_not_directory",
            params: {},
            requestId: "550e8400-e29b-41d4-a716-446655440000",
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
    useUiStore.getState().setDialog({ kind: "project" });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await user.type(
      screen.getByLabelText(/项目文件夹|Project folder/),
      "  D:\\Projects\\Missing  ",
    );
    await user.click(
      screen.getByRole("button", { name: /添加项目|Add project/ }),
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(
      /请选择一个具体的、已存在的项目文件夹|Choose a specific, existing project folder/,
    );
    expect(requestedPaths).toEqual(["D:\\Projects\\Missing"]);
    expect(state.projects).toEqual([]);
    expect(useUiStore.getState().dialog).toEqual({ kind: "project" });
  });
});

describe("WorkspaceDialogs task creation", () => {
  it("creates only worktree tasks and does not offer a workspace-mode selector", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    let submittedBaseBranch: string | undefined;
    let branchesLoaded = false;
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      listProjectBranches: async (request, options) => {
        const response = await baseClient.project.listBranches(
          request,
          options,
        );
        branchesLoaded = true;
        return response;
      },
      createTask: async (request, options) => {
        submittedBaseBranch = request.baseBranch;
        return baseClient.task.create(request, options);
      },
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useUiStore.getState().setDialog({ kind: "task", projectId: "p1" });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    expect(
      screen.queryByRole("combobox", { name: /工作区模式|Workspace mode/ }),
    ).toBeNull();
    expect(
      screen.getByText("Agent 在独立工作树中专注处理一项任务"),
    ).not.toBeNull();
    const titleInput = screen.getByLabelText(/任务标题|Task title/);
    expect(titleInput).not.toHaveAttribute("placeholder");
    expect(
      screen.getByRole("combobox", { name: /基础分支|Base branch/ }),
    ).not.toBeNull();
    await waitFor(() => expect(branchesLoaded).toBe(true));
    await user.type(titleInput, "Worktree task");
    await user.click(
      screen.getByRole("button", { name: /创建任务|Create task/ }),
    );

    await waitFor(() =>
      expect(state.tasks).toEqual([
        {
          id: "t1",
          projectId: "p1",
          workspaceId: "workspace-t1",
          title: "Worktree task",
        },
      ]),
    );
    expect(submittedBaseBranch).toBe("origin/main");
  });

  it("shows a spinner on the create button while worktree provisioning is in flight", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    let releaseCreate: () => void = () => {};
    const createGate = new Promise<void>((resolve) => {
      releaseCreate = resolve;
    });
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      createTask: async (request, options) => {
        await createGate;
        return baseClient.task.create(request, options);
      },
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useUiStore.getState().setDialog({ kind: "task", projectId: "p1" });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: /创建任务|Create task/ }),
      ).toBeEnabled();
    });
    await user.type(
      screen.getByLabelText(/任务标题|Task title/),
      "Slow worktree",
    );
    await user.click(
      screen.getByRole("button", { name: /创建任务|Create task/ }),
    );

    const submitButton = screen.getByRole("button", {
      name: /创建中|Creating/,
    });
    expect(submitButton).toBeDisabled();
    expect(submitButton).toHaveAttribute("aria-busy", "true");
    expect(submitButton.querySelector("[data-slot=spinner]")).not.toBeNull();
    expect(state.tasks).toEqual([]);

    releaseCreate();
    await waitFor(() =>
      expect(state.tasks).toEqual([
        {
          id: "t1",
          projectId: "p1",
          workspaceId: "workspace-t1",
          title: "Slow worktree",
        },
      ]),
    );
  });

  it("explains that worktree mode requires a Git repository", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      createTask: async () => {
        throw new RemoteContractError(
          {
            code: "worktree_requires_git_repository",
            params: {},
            requestId: "550e8400-e29b-41d4-a716-446655440000",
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
    useUiStore.getState().setDialog({ kind: "task", projectId: "p1" });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: /创建任务|Create task/ }),
      ).toBeEnabled();
    });
    await user.type(screen.getByLabelText(/任务标题|Task title/), "Needs Git");
    await user.click(
      screen.getByRole("button", { name: /创建任务|Create task/ }),
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(
      /该目录不是 Git 仓库。请在 Git 仓库下创建 worktree 模式任务。|This directory is not a Git repository/,
    );
    expect(state.tasks).toEqual([]);
  });
});

describe("WorkspaceDialogs worktree task for a plain folder", () => {
  it("explains the folder is not Git and offers no submit or branch lookup", async () => {
    const state = createFixtureState();
    state.projects.push({ id: "p1", name: "Plain" });
    state.workspaces.push({
      id: "workspace-p1",
      projectId: "p1",
      kind: "main",
      lifecycle: "active",
      directory: { kind: "present", git: "notRepository" },
    });
    const listProjectBranches = vi.fn(async () => ({ branches: [] }));
    const client = createTestClient({
      ...createFixtureHandlers(state),
      listProjectBranches,
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useUiStore.getState().setDialog({ kind: "task", projectId: "p1" });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    expect(
      await screen.findByText(
        "该目录不是 Git 仓库。请在 Git 仓库下创建 worktree 模式任务。",
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "创建任务" })).toBeDisabled();
    expect(screen.queryByLabelText("基础分支")).toBeNull();
    expect(listProjectBranches).not.toHaveBeenCalled();
  });
});

describe("WorkspaceDialogs workflow run creation", () => {
  it("creates the run in the Workspace selected by the sidebar row", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    const published = {
      id: "snap-wf1",
      workflowId: "wf1",
      version: "v1",
      graph: "{}",
      createdAt: 1n,
      updatedAt: null,
    };
    state.workflows.push({
      workflow: {
        id: "wf1",
        namespace: "local",
        name: "Review",
        publishedSnapshotId: published.id,
        createdAt: 1n,
        updatedAt: 1n,
      },
      draft: { ...published, id: "draft-wf1", version: "draft" },
      published: [published],
    });
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    let submittedWorkspaceId: string | undefined;
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      createWorkflowRun: async (request, options) => {
        submittedWorkspaceId = request.workspaceId;
        return baseClient.workflowRun.create(request, options);
      },
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useUiStore.getState().setDialog({
      kind: "runWorkflow",
      projectId: "p1",
      workspaceId: "workspace-t1",
      workflowId: "wf1",
      workflowName: "Review",
    });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await user.click(
      screen.getByRole("button", { name: /创建运行|Create run/ }),
    );

    await waitFor(() => {
      expect(submittedWorkspaceId).toBe("workspace-t1");
      expect(state.workflowRuns).toHaveLength(1);
      expect(useUiStore.getState().dialog).toBeNull();
    });
    expect(state.workflowRuns[0]?.workspaceId).toBe("workspace-t1");
  });
});

describe("WorkspaceDialogs project deletion", () => {
  it("deletes every descendant session before deleting the project", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [{ id: "p1", name: "Ora" }];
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
      {
        id: "s2",
        workspaceId: "workspace-t2",
        agentRef: AGENT_REF.opencode,
        status: "running",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    const calls: string[] = [];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      deleteProject: async (request, options) => {
        calls.push(`project:${request.projectId}`);
        return baseClient.project.delete(request, options);
      },
      deleteSession: async (request, options) => {
        calls.push(`session:${request.sessionId}`);
        return baseClient.session.delete(request, options);
      },
    });
    const queued = (id: string) => ({
      identity: "old",
      paused: true,
      items: [{ id, text: "saved" }],
    });
    const store = createChatStore(client.session, {
      followUpStorage: {
        read: () =>
          JSON.stringify({
            s1: queued("a"),
            s2: queued("b"),
            other: queued("c"),
          }),
        write: () => {},
      },
    });
    const Wrapper = createHookWrapper(client, createTestQueryClient(), store);
    useUiStore.getState().setDeleteTarget({
      kind: "project",
      id: "p1",
      name: "Ora",
      sessionIds: ["s1", "s2"],
    });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    expect(screen.getByRole("alertdialog")).toHaveTextContent(
      /2 条排队消息|2 queued messages/,
    );
    await user.click(screen.getByRole("button", { name: /^删除$|^Delete$/ }));

    await waitFor(() => {
      expect(Object.keys(store.getState().queues)).toEqual(["other"]);
      expect(calls).toEqual(["session:s1", "session:s2", "project:p1"]);
      expect(state.sessions).toEqual([]);
      expect(state.projects).toEqual([]);
    });
  });
});

it.each([true, false])(
  "keeps managed files and independent branches on entry deletion (stop fails=%s)",
  async (stopFails) => {
    const user = userEvent.setup();
    const state = createFixtureState();
    const root: Session = {
      id: "managed-root",
      workspaceId: "managed",
      title: "Root",
      agentRef: AGENT_REF.opencode,
      status: "running",
      historyState: { type: "writable" },
      mcpSelection: { mode: "automatic" },
    };
    state.sessions = [
      root,
      {
        ...root,
        id: "branch",
        parentSessionId: root.id,
        forkKind: "after_turn",
      },
    ];
    const base = createTestClient(createFixtureHandlers(state));
    const seen: string[] = [];
    const client = createTestClient({
      ...createFixtureHandlers(state),
      listManaged: async () => ({
        autoAllowSessionIds: [],
        chats: [
          {
            workspaceId: root.workspaceId,
            intentId: "intent",
            relativePath: "opaque",
            sessionId: root.id,
            delivery: "accepted",
            createdAt: 1,
            updatedAt: 1,
            path: "/chats/opaque",
            state: "available",
            identity: "inode",
            size: null,
          },
        ],
        permissions: [],
      }),
      deleteSession: async (req) => {
        seen.push(req.sessionId);
        if (stopFails)
          throw new RemoteContractError(
            {
              code: "resource_in_use",
              params: {},
              requestId: "550e8400-e29b-41d4-a716-446655440000",
            },
            null,
          );
        return base.session.delete(req);
      },
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useUiStore.getState().setDeleteTarget({
      kind: "session",
      id: root.id,
      name: "Root",
      versions: [[root.id, false]],
      pending: 0,
    });
    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );
    expect(
      await screen.findByText(
        /独立分支和文件将保留|Independent branches and files will be kept/,
      ),
    ).toBeInTheDocument();
    expect(screen.queryByRole("checkbox")).toBeNull();
    await user.click(screen.getByRole("button", { name: /^删除$|^Delete$/ }));
    if (stopFails) expect(await screen.findByRole("alert")).toBeInTheDocument();
    else
      await waitFor(() =>
        expect(useUiStore.getState().deleteTarget).toBeNull(),
      );
    expect(seen).toEqual([root.id]);
    expect(state.sessions.map((s) => s.id)).toEqual(
      stopFails ? [root.id, "branch"] : ["branch"],
    );
  },
);
it("sends the confirmed entry membership when deleting a session", async () => {
  const user = userEvent.setup();
  const state = createFixtureState();
  const calls: unknown[] = [];
  const client = createTestClient({
    ...createFixtureHandlers(state),
    deleteSession: async (request) => {
      calls.push(request);
      return { sessionId: request.sessionId };
    },
  });
  const Wrapper = createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );
  const versions: [string, boolean][] = [
    ["s1", false],
    ["edited", true],
  ];
  useUiStore.getState().setDeleteTarget({
    kind: "session",
    id: "s1",
    name: "Test",
    versions,
    pending: 0,
  });
  render(
    <Wrapper>
      <AppI18nProvider>
        <PlatformProvider adapter={createStubPlatform()}>
          <TooltipProvider>
            <WorkspaceDialogs />
          </TooltipProvider>
        </PlatformProvider>
      </AppI18nProvider>
    </Wrapper>,
  );

  await user.click(screen.getByRole("button", { name: /^删除$|^Delete$/ }));

  await waitFor(() =>
    expect(calls).toEqual([{ sessionId: "s1", expectedVersions: versions }]),
  );
});

describe("WorkspaceDialogs task deletion", () => {
  it("deletes every task session before deleting its worktree task", async () => {
    const sessionIds = ["s1", "s2"] as const;
    const description =
      "该任务的会话记录、Git 工作树及其 ora/* 分支将被删除。未提交的修改和仅存在于该分支的提交将永久丢失，此操作无法撤销。";
    const user = userEvent.setup();
    const state = createFixtureState();
    state.tasks = [
      {
        id: "t1",
        projectId: "p1",
        workspaceId: "workspace-t1",
        title: "Delete me",
      },
    ];
    state.sessions = sessionIds.map((id): Session => ({
      id,
      workspaceId: "workspace-t1",
      agentRef: AGENT_REF.opencode,
      status: "running",
      title: null,
      historyState: { type: "writable" },
      mcpSelection: { mode: "automatic" },
    }));
    const calls: string[] = [];
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      deleteTask: async (request, options) => {
        calls.push(`task:${request.taskId}`);
        return baseClient.task.delete(request, options);
      },
      deleteSession: async (request, options) => {
        calls.push(`session:${request.sessionId}`);
        return baseClient.session.delete(request, options);
      },
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    useUiStore.getState().setDeleteTarget({
      kind: "task",
      id: "t1",
      name: "Delete me",
      sessionIds: [...sessionIds],
    });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    expect(screen.getByText(description)).not.toBeNull();
    await user.click(screen.getByRole("button", { name: /^删除$|^Delete$/ }));

    await waitFor(() => {
      expect(calls).toEqual([
        ...sessionIds.map((id) => `session:${id}`),
        "task:t1",
      ]);
      expect(state.sessions).toEqual([]);
      expect(state.tasks).toEqual([]);
    });
  });

  it("uses the standard resource-in-use error for worktree tasks", async () => {
    const expectedError = /无法删除，请先停止正在运行的会话|Unable to delete/;
    const user = userEvent.setup();
    const state = createFixtureState();
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      deleteTask: async () => {
        throw new RemoteContractError(
          {
            code: "resource_in_use",
            params: {},
            requestId: "550e8400-e29b-41d4-a716-446655440000",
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
    useUiStore.getState().setDeleteTarget({
      kind: "task",
      id: "t1",
      name: "Delete me",
      sessionIds: [],
    });

    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceDialogs />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    await user.click(screen.getByRole("button", { name: /^删除$|^Delete$/ }));

    expect(await screen.findByRole("alert")).toHaveTextContent(expectedError);
  });
});

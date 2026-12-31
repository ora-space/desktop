import { workflowRunKeys } from "../../state/data/workflow-runs";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  LocalTransportError,
  type CloudConnection,
  type CloudSession,
  type ContractsClient,
  type Project,
  type Session,
  type Task,
} from "@ora/contracts";
import {
  createChatStore,
  type ChatStore,
  type SessionConversation,
} from "@ora/chat";
import { TooltipProvider } from "@ora/ui";
import { PlatformProvider } from "../../platform";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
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
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import {
  createWorkflowRunMemory,
  workflowRunHandlers,
} from "../../test/memory/workflow-runs";
import type { MockWorkflowRecord } from "../../test/memory/workflows";
import { pluginKeys } from "../../state/data/plugins";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createStubPlatform } from "../../test/stub-platform";
import { useUiStore } from "../../state/stores/ui-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { useDraftSessionsStore } from "../../state/stores/draft-sessions-store";
import { useUnreadSessionsStore } from "../../state/stores/unread-sessions-store";
import { dismissSessionDraft } from "../../state/session-drafts";
import { WorkspaceSidebar } from "./workspace-sidebar";
import { useWorkflowEditorStore } from "../workflow-editor/workflow-editor-store";
import { AGENT_REF } from "../../test/agent-identity";

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return {
    ...createWorkspaceMemory(),
    ...createSessionMemory(),
    ...createWorkflowMemory(),
    ...createWorkflowRunMemory(),
  };
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    ...workspaceHandlers(state),
    ...sessionHandlers(state),
    ...workflowHandlers(state),
    ...workflowRunHandlers(state),
  };
}

const USER = { name: "Eric", email: "eric@example.com" };
// Deliberately not "Ora": the sidebar header renders that as the product mark,
// so a project of the same name makes every text query ambiguous.
const PROJECT: Project = { id: "p1", name: "Ora Desktop" };
const TASK: Task = {
  id: "t1",
  projectId: "p1",
  workspaceId: "workspace-t1",
  title: "Refactor",
};
const SESSION: Session = {
  id: "s1",
  workspaceId: "workspace-t1",
  agentRef: AGENT_REF.opencode,
  status: "running",
  title: null,
  historyState: { type: "writable" },
  mcpSelection: { mode: "automatic" },
};
const DIRECT_SESSION: Session = {
  id: "s-direct",
  workspaceId: "workspace-p1",
  agentRef: AGENT_REF.opencode,
  status: "running",
  title: null,
  historyState: { type: "writable" },
  mcpSelection: { mode: "automatic" },
};

/** Renders the sidebar with the same provider stack AppShell gives it. */
function renderSidebar(
  state: FixtureState,
  chatStore?: ChatStore,
  client = createTestClient(createFixtureHandlers(state)),
  queryClient = createTestQueryClient(),
  followCloudAccount = false,
) {
  const store = chatStore ?? createChatStore(client.session);
  const Wrapper = createHookWrapper(client, queryClient, store);
  return {
    ...render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <WorkspaceSidebar
                user={USER}
                followCloudAccount={followCloudAccount}
              />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    ),
    chatStore: store,
  };
}

/** Builds an idle conversation, overriding only the fields a test cares about. */
function conversation(
  overrides: Partial<SessionConversation> = {},
): SessionConversation {
  return {
    configOptions: [],
    providerLost: false,
    modelChanges: [],
    historyNotices: [],
    turns: [],
    availableCommands: [],
    sessionTitle: null,
    sessionUpdatedAt: null,
    isLoaded: false,
    isLoading: false,
    isResponding: false,
    pendingPermissions: [],
    usage: {
      context: { status: "hidden" },
      lastTurnTokens: { status: "none" },
    },
    error: null,
    ...overrides,
  };
}

/** A library workflow with a published snapshot — the only kind the sidebar picker lists. */
function mockPublishedWorkflow(
  id: string,
  name: string,
  version = "v1",
  sourcePluginId: string | null = null,
): MockWorkflowRecord {
  return {
    workflow: {
      id,
      namespace: "local",
      name,
      publishedSnapshotId: `${id}-pub`,
      createdAt: 0n,
      updatedAt: 0n,
    },
    draft: {
      id: `${id}-draft`,
      workflowId: id,
      version: "draft",
      graph: "{}",
      createdAt: 0n,
      updatedAt: null,
    },
    published: [
      {
        id: `${id}-pub`,
        workflowId: id,
        version,
        graph: "{}",
        createdAt: 0n,
        updatedAt: null,
      },
    ],
    sourcePluginId,
  };
}

/** A draft-only workflow. Sidebar create must not offer it. */
function mockDraftWorkflow(id: string, name: string): MockWorkflowRecord {
  return {
    workflow: {
      id,
      namespace: "local",
      name,
      publishedSnapshotId: null,
      createdAt: 0n,
      updatedAt: 0n,
    },
    draft: {
      id: `${id}-draft`,
      workflowId: id,
      version: "draft",
      graph: "{}",
      createdAt: 0n,
      updatedAt: null,
    },
    published: [],
  };
}

/** Populates the tree the collapse tests operate on. */
function workspaceWithOneSession(): FixtureState {
  const state = createFixtureState();
  state.projects = [PROJECT];
  state.tasks = [TASK];
  state.sessions = [SESSION];
  return state;
}

beforeEach(() => {
  window.localStorage.clear();
  useWorkspaceSelectionStore.setState({
    selection: {
      projectId: null,
      taskId: null,
      sessionId: null,
      workflowRunId: null,
      draftId: null,
    },
    createFocus: null,
  });
  useDraftSessionsStore.getState().clear();
  useUiStore.setState({
    sidebarCollapsed: false,
    collapsedGroups: new Map(),
    expandedProjects: new Set(),
    expandedTasks: new Set(),
    expandedBranches: new Set(),
    treeExpansionBootstrapped: false,
    workflowRunStatusFilterByProjectId: {},
    dialog: null,
    deleteTarget: null,
    workflowEditorOpen: false,
    scheduledTasksOpen: false,
    nativeSessionsOpen: false,
  });
  useWorkflowEditorStore.setState({
    selectedWorkflowId: null,
    managerError: null,
    actions: null,
  });
  useUnreadSessionsStore.setState({ unread: new Set() });
  document.body.removeAttribute("style");
});

/**
 * Finds a tree row by its label.
 *
 * A role query rather than a text one: a branch on its way closed is still in
 * the DOM until the animation ends, and this asks what a user can actually
 * reach at that moment.
 */
function treeRow(label: string): HTMLElement | null {
  return (
    screen
      .queryAllByRole("button", { name: new RegExp(label) })
      .find((element) => element.classList.contains("h-full")) ?? null
  );
}

/** Outer TreeRow shell that also hosts the hover plus / archive controls. */
function treeRowShell(label: string): HTMLElement {
  const row = treeRow(label);
  expect(row).not.toBeNull();
  const shell = row!.closest(".group\\/tree");
  expect(shell).not.toBeNull();
  return shell as HTMLElement;
}

const NEW_SESSION_LABEL = "新建会话|New session";

describe("WorkspaceSidebar", () => {
  it("only toggles project expansion when the project row is clicked", async () => {
    const user = userEvent.setup();
    useWorkspaceSelectionStore
      .getState()
      .selectSession(SESSION.id, TASK.id, PROJECT.id);
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());
    await user.click(treeRow(PROJECT.name)!);

    expect(useWorkspaceSelectionStore.getState().selection).toEqual({
      projectId: PROJECT.id,
      taskId: TASK.id,
      sessionId: SESSION.id,
      workflowRunId: null,
      draftId: null,
    });
    expect(useWorkspaceSelectionStore.getState().createFocus).toEqual({
      projectId: PROJECT.id,
      taskId: null,
    });
    expect(useUiStore.getState().expandedProjects.has(PROJECT.id)).toBe(false);
  });

  it("marks a project whose main folder is missing before it is opened", async () => {
    const state = workspaceWithOneSession();
    state.workspaces.push({
      id: `workspace-${PROJECT.id}`,
      projectId: PROJECT.id,
      kind: "main",
      lifecycle: "active",
      directory: { kind: "missing", path: "/gone/ora" },
    });
    renderSidebar(state);

    const shell = await waitFor(() => treeRowShell(PROJECT.name));
    expect(
      await within(shell).findByLabelText(/目录不存在|Folder missing/),
    ).toBeInTheDocument();
  });

  it("opens worktree creation from the create menu", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await user.click(
      await screen.findByRole("button", {
        name: /在此项目中新建|Create in this project/,
      }),
    );
    await user.click(
      await screen.findByRole("button", {
        name: /新建工作树|New worktree/,
      }),
    );

    expect(useUiStore.getState().dialog).toEqual({
      kind: "task",
      projectId: PROJECT.id,
    });
  });

  it("shows the Ora account once signed in and opens the Cloud settings from it", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    const signedIn: CloudConnection = {
      kind: "configured",
      server: "https://ora.example.com",
      session: {
        kind: "signedIn",
        account: { id: "u-alice", displayName: "Alice" },
      },
    };
    const client = createTestClient({
      ...createFixtureHandlers(state),
      getCloudConnection: async () => signedIn,
    });
    renderSidebar(state, undefined, client, undefined, true);

    const chip = await screen.findByRole("button", {
      name: /Alice 的账户|Alice account/,
    });
    expect(chip).toHaveTextContent("ora.example.com");
    expect(chip).not.toHaveTextContent(USER.email);
    await user.click(chip);
    expect(useUiStore.getState()).toMatchObject({
      settingsOpen: true,
      settingsCategory: "cloud",
    });
  });

  it("invites the sign-in while signed out and starts it from the button", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    const configured = (session: CloudSession): CloudConnection => ({
      kind: "configured",
      server: "https://ora.example.com",
      session,
    });
    let started = 0;
    const client = createTestClient({
      ...createFixtureHandlers(state),
      getCloudConnection: async () =>
        configured({ kind: "signedOut", failure: null }),
      startCloudLogin: async () => {
        started += 1;
        return configured({ kind: "signingIn" });
      },
    });
    renderSidebar(state, undefined, client, undefined, true);

    const signIn = await screen.findByRole("button", {
      name: /^(登录|Sign in)$/,
    });
    const chip = screen.getByRole("button", {
      name: /Eric 的账户|Eric account/,
    });
    expect(chip).toHaveTextContent(/未登录 Ora|Not signed in to Ora/);
    expect(chip).not.toHaveTextContent(USER.email);
    await user.click(signIn);

    expect(started).toBe(1);
    expect(
      await screen.findByRole("button", { name: /^(取消|Cancel)$/ }),
    ).toBeInTheDocument();
    expect(chip).toHaveTextContent(
      /正在浏览器中登录|Signing in in the browser/,
    );
  });

  it("signs in again from an expired sign-in and cancels one in progress", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    const configured = (session: CloudSession): CloudConnection => ({
      kind: "configured",
      server: "https://ora.example.com",
      session,
    });
    const calls: string[] = [];
    const client = createTestClient({
      ...createFixtureHandlers(state),
      getCloudConnection: async () => configured({ kind: "needsSignIn" }),
      startCloudLogin: async () => {
        calls.push("start");
        return configured({ kind: "signingIn" });
      },
      cancelCloudLogin: async () => {
        calls.push("cancel");
        return configured({ kind: "signedOut", failure: null });
      },
    });
    renderSidebar(state, undefined, client, undefined, true);

    const chip = await screen.findByRole("button", {
      name: /Eric 的账户|Eric account/,
    });
    await screen.findByRole("button", { name: /^(重新登录|Sign in again)$/ });
    expect(chip).toHaveTextContent(/Ora 登录已过期|Ora sign-in expired/);
    await user.click(
      screen.getByRole("button", { name: /^(重新登录|Sign in again)$/ }),
    );
    await user.click(
      await screen.findByRole("button", { name: /^(取消|Cancel)$/ }),
    );

    expect(calls).toEqual(["start", "cancel"]);
    expect(
      await screen.findByRole("button", { name: /^(登录|Sign in)$/ }),
    ).toBeInTheDocument();
    expect(chip).toHaveTextContent(/未登录 Ora|Not signed in to Ora/);
  });

  it("tells a failed sign-in from a declined one and offers no button without the secure store", async () => {
    const state = workspaceWithOneSession();
    const show = async (session: CloudSession) => {
      const client = createTestClient({
        ...createFixtureHandlers(state),
        getCloudConnection: async () => ({
          kind: "configured",
          server: "https://ora.example.com",
          session,
        }),
      });
      const view = renderSidebar(state, undefined, client, undefined, true);
      return view;
    };

    const failed = await show({ kind: "signedOut", failure: "timedOut" });
    expect(
      await screen.findByText(/登录未完成|Sign-in didn't finish/),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /^(登录|Sign in)$/ }),
    ).toBeInTheDocument();
    failed.unmount();

    const declined = await show({ kind: "signedOut", failure: "denied" });
    expect(
      await screen.findByText(/未登录 Ora|Not signed in to Ora/),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(/登录未完成|Sign-in didn't finish/),
    ).not.toBeInTheDocument();
    declined.unmount();

    await show({ kind: "storageUnavailable", reason: "locked" });
    expect(
      await screen.findByText(/无法保存 Ora 登录|Can't keep the Ora sign-in/),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", {
        name: /^(登录|Sign in|重新登录|Sign in again)$/,
      }),
    ).not.toBeInTheDocument();
  });

  it("sends a sign-in without an address to the Cloud settings", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    const client = createTestClient({
      ...createFixtureHandlers(state),
      getCloudConnection: async () => ({ kind: "notConfigured" }),
    });
    renderSidebar(state, undefined, client, undefined, true);

    await user.click(
      await screen.findByRole("button", { name: /^(登录|Sign in)$/ }),
    );
    expect(useUiStore.getState()).toMatchObject({
      settingsOpen: true,
      settingsCategory: "cloud",
    });
  });

  it("shows the Git identity while not signed in to Ora", async () => {
    renderSidebar(workspaceWithOneSession());
    const chip = await screen.findByRole("button", {
      name: /Eric 的账户|Eric account/,
    });
    expect(chip).toHaveTextContent(USER.email);
  });

  it("searches hidden managed groups and keeps selected branches inside the recent three", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    const chats = [1, 2, 3, 4].map((i) => ({
      workspaceId: "managed-" + i,
      intentId: "i" + i,
      relativePath: "opaque" + i,
      sessionId: "managed-chat-" + i,
      delivery: "accepted",
      createdAt: i,
      updatedAt: i,
      path: null,
      state: "available" as const,
      identity: "id" + i,
      size: null,
    }));
    state.sessions.push(
      ...chats.map((c, i) => ({
        ...SESSION,
        id: c.sessionId,
        workspaceId: c.workspaceId,
        title: "Managed title " + (i + 1),
      })),
    );
    state.sessions.push({
      ...SESSION,
      id: "old-branch",
      workspaceId: "managed-1",
      title: "Unique child",
      forkKind: "after_turn",
      parentSessionId: "managed-chat-1",
    });
    const client = createTestClient({
      ...createFixtureHandlers(state),
      listManaged: async () => ({
        autoAllowSessionIds: [],
        chats,
        permissions: [],
      }),
    });
    renderSidebar(state, undefined, client);
    expect(await screen.findByText("Managed title 4")).toBeInTheDocument();
    expect(screen.queryByText("Managed title 1")).toBeNull();
    const search = screen.getByPlaceholderText(/搜索工作区|Search workspace/);
    await user.type(search, "Unique child");
    await user.click(await screen.findByText("Unique child"));
    await user.clear(search);
    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: null,
      sessionId: "old-branch",
    });
    expect(screen.getByText("Managed title 1")).toBeInTheDocument();
    expect(screen.queryByText("Managed title 2")).toBeNull();
  });

  it("starts a blank chat from the new-chat control above search", async () => {
    const user = userEvent.setup();
    useWorkspaceSelectionStore
      .getState()
      .selectSession(SESSION.id, TASK.id, PROJECT.id);
    renderSidebar(workspaceWithOneSession());

    await user.click(
      await screen.findByRole("button", { name: /新聊天|New chat/ }),
    );

    // The global shortcut never inherits the active project or worktree.
    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: null,
      taskId: null,
      sessionId: null,
      workflowRunId: null,
    });
    expect(useWorkspaceSelectionStore.getState().selection.draftId).toEqual(
      expect.any(String),
    );
    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
  });

  it("ignores a project row clicked while another session stays selected", async () => {
    const user = userEvent.setup();
    const other: Project = {
      id: "p2",
      name: "Other App",
    };
    const state = workspaceWithOneSession();
    state.projects = [PROJECT, other];
    useWorkspaceSelectionStore
      .getState()
      .selectSession(SESSION.id, TASK.id, PROJECT.id);
    renderSidebar(state);

    await waitFor(() => expect(treeRow(other.name)).not.toBeNull());
    await user.click(screen.getByText(other.name));
    expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
      SESSION.id,
    );
    expect(useWorkspaceSelectionStore.getState().createFocus).toEqual({
      projectId: other.id,
      taskId: null,
    });

    await user.click(
      await screen.findByRole("button", { name: /新聊天|New chat/ }),
    );

    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: null,
      taskId: null,
      sessionId: null,
      workflowRunId: null,
    });
    expect(useWorkspaceSelectionStore.getState().selection.draftId).toEqual(
      expect.any(String),
    );
  });

  it("keeps global New chat independent from the focused worktree", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    // Preselect a live session so a regression that wrongly routes the worktree
    // row through selectTask (yanking the composer) is caught: starting from
    // an empty selection, a null-sessionId assertion would pass either way.
    useWorkspaceSelectionStore
      .getState()
      .selectSession(SESSION.id, TASK.id, PROJECT.id);
    renderSidebar(state);

    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());
    await user.click(treeRow(TASK.title)!);
    // Clicking a worktree row only sets focus; it must not move the
    // composer off the live session.
    expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
      SESSION.id,
    );
    expect(useWorkspaceSelectionStore.getState().createFocus).toEqual({
      projectId: PROJECT.id,
      taskId: TASK.id,
    });

    await user.click(
      await screen.findByRole("button", { name: /新聊天|New chat/ }),
    );

    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: null,
      taskId: null,
      sessionId: null,
      workflowRunId: null,
    });
    expect(useWorkspaceSelectionStore.getState().selection.draftId).toEqual(
      expect.any(String),
    );
  });

  it("keeps New chat visible when the selected chat belongs to the main workspace", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.projects = [PROJECT];
    state.tasks = [];
    state.sessions = [DIRECT_SESSION];
    // Ordinary sessions select the project directly because they have no Task.
    useWorkspaceSelectionStore
      .getState()
      .selectSessionBeforeTask(DIRECT_SESSION.id, PROJECT.id);
    renderSidebar(state);

    await user.click(
      await screen.findByRole("button", { name: /新聊天|New chat/ }),
    );

    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: null,
      taskId: null,
      sessionId: null,
      workflowRunId: null,
    });
    expect(useWorkspaceSelectionStore.getState().selection.draftId).toEqual(
      expect.any(String),
    );
    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
  });

  it("discards an empty draft when another session is selected", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    state.sessions = [{ ...SESSION, title: "Review auth" }];
    useWorkspaceSelectionStore
      .getState()
      .selectSession(SESSION.id, TASK.id, PROJECT.id);
    renderSidebar(state);

    await user.click(
      await screen.findByRole("button", { name: /新聊天|New chat/ }),
    );
    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());

    await user.click(screen.getByText("Review auth"));

    expect(useWorkspaceSelectionStore.getState().selection).toEqual({
      projectId: PROJECT.id,
      taskId: TASK.id,
      sessionId: SESSION.id,
      workflowRunId: null,
      draftId: null,
    });
    expect(treeRow(NEW_SESSION_LABEL)).toBeNull();
    expect(useDraftSessionsStore.getState().drafts).toHaveLength(0);
  });

  it.each([true, false])(
    "returns focus to the adjacent title after dismissing a typed draft (branches: %s)",
    async (branched) => {
      const user = userEvent.setup();
      const state = workspaceWithOneSession();
      state.sessions = [{ ...SESSION, title: "Review auth" }];
      if (branched)
        state.sessions.push({
          ...SESSION,
          id: "child",
          parentSessionId: SESSION.id,
          rootSessionId: SESSION.id,
          forkKind: "after_turn",
          branchNumber: 1,
          title: "Child",
        });
      useWorkspaceSelectionStore
        .getState()
        .selectSession(SESSION.id, TASK.id, PROJECT.id);
      renderSidebar(state);
      await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());
      await user.click(
        within(treeRowShell(TASK.title)).getByRole("button", {
          name: /在此任务中新建|Create in this task/,
        }),
      );
      await user.click(
        await screen.findByRole("button", { name: /^新建任务$|^New task$/ }),
      );
      const draftId = useWorkspaceSelectionStore.getState().selection.draftId;
      expect(draftId).toEqual(expect.any(String));
      act(() => {
        useDraftSessionsStore
          .getState()
          .updateContent(draftId!, { text: "keep this" });
      });

      await waitFor(() => expect(treeRow("keep this")).not.toBeNull());
      await user.click(screen.getByText("Review auth"));
      expect(treeRow("keep this")).not.toBeNull();
      expect(useDraftSessionsStore.getState().drafts).toHaveLength(1);

      await user.click(
        screen.getByRole("button", { name: /关闭草稿|Dismiss draft/ }),
      );
      expect(treeRow("keep this")).toBeNull();
      expect(useDraftSessionsStore.getState().drafts).toHaveLength(0);
      await waitFor(() =>
        expect(
          within(screen.getByRole("navigation"))
            .getByText("Review auth")
            .closest("button"),
        ).toHaveFocus(),
      );
    },
  );

  it("starts a muted draft from the Workspace create menu", async () => {
    const user = userEvent.setup();
    useWorkspaceSelectionStore
      .getState()
      .selectSession(SESSION.id, TASK.id, PROJECT.id);
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());
    await user.click(
      within(treeRowShell(TASK.title)).getByRole("button", {
        name: /在此任务中新建|Create in this task/,
      }),
    );
    await user.click(
      await screen.findByRole("button", { name: /^新建任务$|^New task$/ }),
    );

    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: PROJECT.id,
      taskId: TASK.id,
      sessionId: null,
      workflowRunId: null,
    });
    expect(useWorkspaceSelectionStore.getState().selection.draftId).toEqual(
      expect.any(String),
    );
    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
  });

  it("collapses a worktree on click without discarding an existing draft", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    await user.click(
      within(treeRowShell(TASK.title)).getByRole("button", {
        name: /在此任务中新建|Create in this task/,
      }),
    );
    await user.click(
      await screen.findByRole("button", { name: /^新建任务$|^New task$/ }),
    );
    expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull();

    await user.click(treeRow(TASK.title)!);

    expect(useUiStore.getState().expandedTasks.has(TASK.id)).toBe(false);
    expect(treeRow(NEW_SESSION_LABEL)).toBeNull();
    expect(useWorkspaceSelectionStore.getState().selection.draftId).toEqual(
      expect.any(String),
    );
  });

  it("opens the live session when a bound draft row is clicked", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    state.sessions = [{ ...SESSION, title: "Review auth" }];
    renderSidebar(state);

    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());
    await user.click(
      within(treeRowShell(TASK.title)).getByRole("button", {
        name: /在此任务中新建|Create in this task/,
      }),
    );
    await user.click(
      await screen.findByRole("button", { name: /^新建任务$|^New task$/ }),
    );
    const draftId = useWorkspaceSelectionStore.getState().selection.draftId!;
    act(() => {
      useDraftSessionsStore.getState().updateContent(draftId, {
        text: "in flight",
      });
      useDraftSessionsStore.getState().bindToSession(draftId, "pending-s");
      useWorkspaceSelectionStore
        .getState()
        .selectSession("pending-s", TASK.id, PROJECT.id);
    });

    await user.click(screen.getByText("Review auth"));
    await waitFor(() => expect(treeRow("in flight")).not.toBeNull());
    await user.click(screen.getByText("in flight"));

    expect(useWorkspaceSelectionStore.getState().selection).toEqual({
      projectId: PROJECT.id,
      taskId: TASK.id,
      sessionId: "pending-s",
      workflowRunId: null,
      draftId: null,
    });
  });

  it("moves selection onto a bound draft's persisted session before removing the row", async () => {
    const draftId = useDraftSessionsStore
      .getState()
      .ensureEmptyDraft({ projectId: PROJECT.id, taskId: TASK.id });
    useDraftSessionsStore
      .getState()
      .updateContent(draftId, { text: "sending" });
    useDraftSessionsStore.getState().bindToSession(draftId, SESSION.id);
    useWorkspaceSelectionStore
      .getState()
      .selectDraft(draftId, TASK.id, PROJECT.id);

    renderSidebar(workspaceWithOneSession());

    await waitFor(() =>
      expect(useWorkspaceSelectionStore.getState().selection).toEqual({
        projectId: PROJECT.id,
        taskId: TASK.id,
        sessionId: SESSION.id,
        workflowRunId: null,
        draftId: null,
      }),
    );
    expect(useDraftSessionsStore.getState().drafts).toEqual([]);
  });

  it("keeps the live session selected when a bound draft is dismissed", async () => {
    const id = useDraftSessionsStore
      .getState()
      .ensureEmptyDraft({ projectId: PROJECT.id, taskId: TASK.id });
    useDraftSessionsStore.getState().updateContent(id, { text: "sending" });
    // Bind to a session id the list does not carry yet so the muted row stays visible.
    useDraftSessionsStore.getState().bindToSession(id, "pending-s");
    useWorkspaceSelectionStore
      .getState()
      .selectSession("pending-s", TASK.id, PROJECT.id);
    useUiStore.getState().expandProject(PROJECT.id);
    useUiStore.getState().expandTask(TASK.id);
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow("sending")).not.toBeNull());
    expect(
      screen.queryByRole("button", { name: /关闭草稿|Dismiss draft/ }),
    ).toBeNull();

    act(() => {
      dismissSessionDraft(id);
    });

    expect(useDraftSessionsStore.getState().drafts).toHaveLength(0);
    expect(useWorkspaceSelectionStore.getState().selection).toEqual({
      projectId: PROJECT.id,
      taskId: TASK.id,
      sessionId: "pending-s",
      workflowRunId: null,
      draftId: null,
    });
  });

  it("starts a blank direct chat from the create menu", async () => {
    const user = userEvent.setup();
    useWorkspaceSelectionStore
      .getState()
      .selectSession(SESSION.id, TASK.id, PROJECT.id);
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await user.click(
      await screen.findByRole("button", {
        name: /在此项目中新建|Create in this project/,
      }),
    );
    await user.click(
      await screen.findByRole("button", { name: /^新建任务$|^New task$/ }),
    );

    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: PROJECT.id,
      taskId: null,
      sessionId: null,
      workflowRunId: null,
    });
    expect(useWorkspaceSelectionStore.getState().selection.draftId).toEqual(
      expect.any(String),
    );
    expect(useUiStore.getState().dialog).toBeNull();
  });

  it("creates a worktree task from the project row plus", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await user.click(
      await screen.findByRole("button", {
        name: /在此项目中新建|Create in this project/,
      }),
    );
    await user.click(
      await screen.findByRole("button", {
        name: /新建工作树|New worktree/,
      }),
    );

    expect(useUiStore.getState().dialog).toEqual({
      kind: "task",
      projectId: PROJECT.id,
    });
  });

  it("collects every descendant session when deleting a project", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    state.sessions.push({
      id: "s2",
      workspaceId: "workspace-p1",
      agentRef: AGENT_REF.opencode,
      status: "running",
      title: null,
      historyState: { type: "writable" },
      mcpSelection: { mode: "automatic" },
    });
    renderSidebar(state);

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow(PROJECT.name)!,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /删除|Delete/ }),
    );

    expect(useUiStore.getState().deleteTarget).toEqual({
      kind: "project",
      id: PROJECT.id,
      name: PROJECT.name,
      sessionIds: ["s2", "s1"],
    });
  });

  it("does not render overflow menus on workspace tree rows", async () => {
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    expect(
      screen.queryByRole("button", { name: /打开操作菜单|Open actions/ }),
    ).toBeNull();
  });

  it("starts a new direct chat from the create menu without losing the selected project", async () => {
    const user = userEvent.setup();
    useWorkspaceSelectionStore
      .getState()
      .selectSession(SESSION.id, TASK.id, PROJECT.id);
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await user.click(
      await screen.findByRole("button", {
        name: /在此项目中新建|Create in this project/,
      }),
    );
    await user.click(
      await screen.findByRole("button", { name: /^新建任务$|^New task$/ }),
    );

    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: PROJECT.id,
      taskId: null,
      sessionId: null,
      workflowRunId: null,
    });
    expect(useWorkspaceSelectionStore.getState().selection.draftId).toEqual(
      expect.any(String),
    );
  });

  it("starts a new task under a worktree on double-click", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());
    await user.dblClick(treeRow(TASK.title)!);

    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: PROJECT.id,
      taskId: TASK.id,
      sessionId: null,
      workflowRunId: null,
    });
    expect(useWorkspaceSelectionStore.getState().selection.draftId).toEqual(
      expect.any(String),
    );
    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
  });

  it("starts a new task under a project on double-click", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await user.dblClick(treeRow(PROJECT.name)!);

    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: PROJECT.id,
      taskId: null,
      sessionId: null,
      workflowRunId: null,
    });
    expect(useWorkspaceSelectionStore.getState().selection.draftId).toEqual(
      expect.any(String),
    );
    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
  });

  it("shows an archive control on session rows instead of the overflow menu", async () => {
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    const sessionRow = treeRow(NEW_SESSION_LABEL)!.parentElement!;
    expect(
      within(sessionRow).getByRole("button", { name: /归档|Archive/ }),
    ).not.toBeNull();
    expect(
      within(sessionRow).queryByRole("button", {
        name: /打开操作菜单|Open actions/,
      }),
    ).toBeNull();
  });

  it("shows an archive control on workflow run rows", async () => {
    const state = workspaceWithOneSession();
    state.workflowRuns = [
      {
        id: "run1",
        projectId: PROJECT.id,
        workflowId: "wf1",
        snapshotId: "snap1",
        version: "v3",
        name: "Review bot",
        status: "pending",
        workspaceId: "workspace-p1",
        createdAt: 0n,
        updatedAt: 0n,
      },
    ];
    renderSidebar(state);

    await waitFor(() => expect(treeRow("Review bot")).not.toBeNull());
    const versionMark = within(treeRow("Review bot")!).getByText("v3");
    expect(versionMark).not.toBeNull();
    // The version stays hidden until the row is hovered or keyboard-focused.
    expect(versionMark.className).toContain("opacity-0");
    expect(versionMark.className).toContain("group-hover/tree:opacity-100");
    expect(versionMark.className).toContain(
      "group-focus-within/tree:opacity-100",
    );
    const runRow = treeRow("Review bot")!.closest(
      "div.group\\/tree",
    ) as HTMLElement;
    expect(
      within(runRow).getByRole("button", { name: /归档|Archive/ }),
    ).not.toBeNull();
  });

  it("labels a stopped historical run whose workflow has been deleted", async () => {
    const state = workspaceWithOneSession();
    state.workflowRuns = [
      {
        id: "archived-run",
        projectId: PROJECT.id,
        workflowId: "deleted-workflow",
        workflowDeleted: true,
        snapshotId: "frozen",
        version: "v1",
        name: "Historical review",
        status: "succeeded",
        workspaceId: "workspace-p1",
        createdAt: 0n,
        updatedAt: 0n,
      },
    ];
    renderSidebar(state);

    const label = await screen.findByText(/工作流已删除|Workflow deleted/);
    expect(label).not.toHaveClass("opacity-0");
    expect(treeRow("Historical review")).not.toBeNull();
  });

  it("keeps the same action marker across selections until each row clears", async () => {
    const queryClient = createTestQueryClient();
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    state.workflowRuns = [
      {
        id: "run1",
        projectId: PROJECT.id,
        workflowId: "wf1",
        snapshotId: "snap1",
        version: "v3",
        name: "Review bot",
        status: "awaitingInput",
        workspaceId: "workspace-p1",
        createdAt: 0n,
        updatedAt: 0n,
      },
    ];
    const { chatStore } = renderSidebar(
      state,
      undefined,
      undefined,
      queryClient,
    );
    await waitFor(() => expect(treeRow("Review bot")).not.toBeNull());
    const label = appI18n.t("sidebar.interactionRequired");
    const pending = (ids: string[]) =>
      act(() => {
        chatStore.setState({
          conversations: {
            [SESSION.id]: conversation({
              isResponding: true,
              pendingPermissions: ids.map((permissionRequestId) => ({
                permissionRequestId,
                toolCall: { toolCallId: permissionRequestId },
                options: [],
              })),
            }),
          },
        });
      });
    pending(["a", "b"]);
    const marker = (title: string) =>
      within(treeRow(title)!).getByRole("img", { name: label });
    expect(marker(NEW_SESSION_LABEL).outerHTML).toBe(
      marker("Review bot").outerHTML,
    );
    expect(marker("Review bot")).toHaveClass("text-amber-500");
    await user.click(treeRow(NEW_SESSION_LABEL)!);
    await user.click(treeRow("Review bot")!);
    pending(["b"]);
    expect(screen.getAllByRole("img", { name: label })).toHaveLength(2);
    expect(workingIndicator()).toBeNull();
    pending([]);
    expect(workingIndicator()).toBeInTheDocument();
    expect(marker("Review bot")).toBeInTheDocument();
    state.workflowRuns[0] = { ...state.workflowRuns[0]!, status: "cancelled" };
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: workflowRunKeys.byProject(PROJECT.id),
      });
    });
    await waitFor(() => expect(screen.queryByLabelText(label)).toBeNull());
    expect(
      within(treeRow("Review bot")!).getByLabelText(
        appI18n.t("workflowRun.status.cancelled"),
      ),
    ).toBeInTheDocument();
  });

  it("keeps a refreshed worktree run selectable under its owning task", async () => {
    const user = userEvent.setup();
    const queryClient = createTestQueryClient();
    const state = workspaceWithOneSession();
    state.workflowRuns = [
      {
        id: "run-task",
        projectId: PROJECT.id,
        workflowId: "wf-task",
        snapshotId: "snap-task",
        version: "v1",
        name: "Task workflow",
        status: "pending",
        workspaceId: TASK.workspaceId,
        createdAt: 0n,
        updatedAt: 0n,
      },
      {
        id: "run-project",
        projectId: PROJECT.id,
        workflowId: "wf-project",
        snapshotId: "snap-project",
        version: "v2",
        name: "Project workflow",
        status: "pending",
        workspaceId: "workspace-p1",
        createdAt: 0n,
        updatedAt: 0n,
      },
    ];
    renderSidebar(state, undefined, undefined, queryClient);

    await waitFor(() => {
      expect(treeRow("Task workflow")).not.toBeNull();
      expect(treeRow("Project workflow")).not.toBeNull();
    });

    expect(treeRow("Task workflow")!.style.paddingLeft).toBe("44px");
    expect(treeRow("Project workflow")!.style.paddingLeft).toBe("26px");

    state.workflowRuns[0] = { ...state.workflowRuns[0]!, status: "succeeded" };
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: workflowRunKeys.byProject(PROJECT.id),
      });
    });
    expect(
      await within(treeRow("Task workflow")!).findByLabelText(
        appI18n.t("workflowRun.status.succeeded"),
      ),
    ).toBeInTheDocument();
    await user.click(treeRow("Task workflow")!);
    expect(useWorkspaceSelectionStore.getState().selection).toMatchObject({
      projectId: PROJECT.id,
      taskId: TASK.id,
      workflowRunId: "run-task",
    });
  });

  const run = {
    id: "pending",
    projectId: PROJECT.id,
    workflowId: "wf",
    snapshotId: "snap",
    version: "v1",
    name: "Pipeline",
    status: "pending" as const,
    workspaceId: "workspace-p1",
    createdAt: 0n,
    updatedAt: 0n,
  };
  const workflows = /^工作流$|^Workflows$/;
  const sessions = /^会话$|^Sessions$/;
  const trees = /^工作树$|^Worktrees$/;
  const group = (name: RegExp) =>
    within(screen.getByRole("heading", { name })).getByRole("button");

  it("keeps creation available without groups and shows a direct draft", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    state.sessions = [];
    state.tasks = [];
    renderSidebar(state);
    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await waitFor(() =>
      expect(screen.queryByRole("heading", { name: workflows })).toBeNull(),
    );
    expect(screen.queryByRole("heading", { name: sessions })).toBeNull();
    expect(screen.queryByRole("heading", { name: trees })).toBeNull();
    await user.dblClick(treeRow(PROJECT.name)!);
    await screen.findByRole("heading", { name: sessions });
    expect(group(sessions)).toHaveAttribute("aria-expanded", "true");
    expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull();
  });

  it("distinguishes loading and failed run queries from a successful empty list", async () => {
    const state = workspaceWithOneSession();
    const handlers = createFixtureHandlers(state);
    let rejectQuery!: (reason: Error) => void;
    const pending = new Promise<never>((_, reject) => {
      rejectQuery = reject;
    });
    handlers.listWorkflowRuns = () => pending;
    renderSidebar(state, undefined, createTestClient(handlers));
    const heading = await screen.findByRole("heading", { name: workflows });
    const section = within(heading.closest("section")!);
    expect(
      section.getByText(/正在加载工作区|Loading workspace/),
    ).toBeInTheDocument();
    rejectQuery(new LocalTransportError("tauri_invoke_failure", "offline"));
    expect(await section.findByRole("alert")).toBeInTheDocument();
  });

  it("keeps cached runs searchable and filterable until a failed refresh recovers", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    state.workflowRuns = [{ ...run, status: "succeeded" }];
    const handlers = createFixtureHandlers(state);
    const list = vi.spyOn(handlers, "listWorkflowRuns");
    const client = createTestQueryClient();
    const refresh = () =>
      act(async () => {
        await client.invalidateQueries({
          queryKey: workflowRunKeys.byProject(PROJECT.id),
        });
      });
    renderSidebar(state, undefined, createTestClient(handlers), client);
    await waitFor(() => expect(treeRow(run.name)).not.toBeNull());
    list.mockRejectedValue(
      new LocalTransportError("tauri_invoke_failure", "offline"),
    );
    await refresh();
    await screen.findByRole("alert");
    expect(treeRow(run.name)).not.toBeNull();
    const search = screen.getByPlaceholderText(/搜索工作区|Search workspace/);
    await user.type(search, run.name);
    expect(treeRow(run.name)).not.toBeNull();
    await user.clear(search);
    act(() =>
      useUiStore.getState().setWorkflowRunStatusFilter(PROJECT.id, "failed"),
    );
    expect(treeRow(run.name)).toBeNull();
    act(() =>
      useUiStore.getState().setWorkflowRunStatusFilter(PROJECT.id, "all"),
    );
    expect(treeRow(run.name)).not.toBeNull();
    list.mockReset();
    state.workflowRuns = [{ ...run, name: "Recovered" }];
    await refresh();
    await waitFor(() => expect(treeRow("Recovered")).not.toBeNull());
    expect(screen.queryByRole("alert")).toBeNull();
    expect(treeRow(run.name)).toBeNull();
  });

  it.each([null, TASK.id])(
    "keeps both project groups folded on global New chat from task %s",
    async (taskId) => {
      const user = userEvent.setup();
      const state = workspaceWithOneSession();
      state.sessions.push({ ...DIRECT_SESSION, title: "Direct chat" });
      const selection = useWorkspaceSelectionStore.getState();
      if (taskId) selection.selectSession(SESSION.id, taskId, PROJECT.id);
      else selection.selectSessionBeforeTask(DIRECT_SESSION.id, PROJECT.id);
      renderSidebar(state);
      await screen.findByRole("heading", { name: sessions });
      await user.click(group(sessions));
      await user.click(group(trees));
      await user.click(screen.getByRole("button", { name: /新聊天|New chat/ }));
      await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
      expect(group(taskId ? trees : sessions)).toHaveAttribute(
        "aria-expanded",
        "false",
      );
      expect(group(taskId ? sessions : trees)).toHaveAttribute(
        "aria-expanded",
        "false",
      );
    },
  );

  it("updates on the first and last main run even while folded", async () => {
    const state = workspaceWithOneSession();
    const client = createTestQueryClient();
    const queryKey = workflowRunKeys.byProject(PROJECT.id);
    renderSidebar(state, undefined, undefined, client);
    await waitFor(() => expect(client.getQueryData(queryKey)).toEqual([]));
    expect(screen.queryByRole("heading", { name: workflows })).toBeNull();
    state.workflowRuns = [run];
    await act(async () => {
      await client.invalidateQueries({ queryKey });
    });
    await waitFor(() => expect(treeRow(run.name)).not.toBeNull());
    await userEvent.setup().click(group(workflows));
    expect(treeRow(run.name)).toBeNull();
    state.workflowRuns = [];
    await act(async () => {
      await client.invalidateQueries({ queryKey });
    });
    await waitFor(() =>
      expect(screen.queryByRole("heading", { name: workflows })).toBeNull(),
    );
  });

  it("keeps a clearable filter for worktree-only runs with no matches", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    state.workflowRuns = [{ ...run, workspaceId: TASK.workspaceId }];
    useUiStore.getState().setWorkflowRunStatusFilter(PROJECT.id, "failed");
    renderSidebar(state);
    await screen.findByRole("heading", { name: trees });
    await waitFor(() =>
      expect(screen.queryByRole("heading", { name: workflows })).toBeNull(),
    );
    expect(treeRow(run.name)).toBeNull();
    expect(
      screen.getByText(/暂无该状态的工作流|No workflows with this status/),
    ).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", {
        name: /筛选工作流状态|Filter workflow status/,
      }),
    );
    await user.click(
      await screen.findByRole("menuitemradio", {
        name: /全部状态|All statuses/,
      }),
    );
    await waitFor(() => expect(treeRow(run.name)).not.toBeNull());
    expect(group(trees)).toHaveAttribute("aria-expanded", "true");
  });

  it("isolates projects and groups, restoring folds and selection after search", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    state.projects.push({ id: "p2", name: "Second" });
    state.tasks.push({
      ...TASK,
      id: "t2",
      projectId: "p2",
      workspaceId: "workspace-t2",
      title: "Other tree",
    });
    state.workflowRuns = [run];
    state.sessions.push({ ...DIRECT_SESSION, title: "Direct chat" });
    renderSidebar(state);
    await waitFor(() => expect(treeRow(run.name)).not.toBeNull());
    await user.click(treeRow("Direct chat")!);
    const selection = useWorkspaceSelectionStore.getState().selection;
    const expanded = useUiStore.getState().expandedTasks;
    group(sessions).focus();
    await user.keyboard("{Enter}");
    expect(treeRow("Direct chat")).toBeNull();
    expect(treeRow(run.name)).not.toBeNull();
    await user.click(group(workflows));
    expect(treeRow(TASK.title)).not.toBeNull();
    await user.click(
      within(treeRow(TASK.title)!.closest("section")!).getByRole("button", {
        name: trees,
      }),
    );
    expect(treeRow("Other tree")).not.toBeNull();
    expect(treeRow(TASK.title)).toBeNull();
    const search = screen.getByPlaceholderText(/搜索工作区|Search workspace/);
    await user.type(search, "Other tree");
    await user.clear(search);
    await user.type(search, "Direct chat");
    await waitFor(() => expect(treeRow("Direct chat")).not.toBeNull());
    await user.clear(search);
    await waitFor(() =>
      expect(group(sessions)).toHaveAttribute("aria-expanded", "false"),
    );
    expect(group(workflows)).toHaveAttribute("aria-expanded", "false");
    expect(treeRow(TASK.title)).toBeNull();
    expect(useWorkspaceSelectionStore.getState().selection).toEqual(selection);
    expect(useUiStore.getState().expandedTasks).toEqual(expanded);
  });

  it("filters project and nested task workflow rows by display status", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    state.workflowRuns = [
      {
        id: "run-ok",
        projectId: PROJECT.id,
        workflowId: "wf-ok",
        snapshotId: "snap-ok",
        version: "v1",
        name: "Green run",
        status: "succeeded",
        workspaceId: "workspace-p1",
        createdAt: 0n,
        updatedAt: 0n,
      },
      {
        id: "run-hitl",
        projectId: PROJECT.id,
        workflowId: "wf-hitl",
        snapshotId: "snap-hitl",
        version: "v1",
        name: "HITL run",
        status: "awaitingInput",
        workspaceId: "workspace-p1",
        createdAt: 0n,
        updatedAt: 0n,
      },
      {
        id: "run-task-hitl",
        projectId: PROJECT.id,
        workflowId: "wf-task-hitl",
        snapshotId: "snap-task-hitl",
        version: "v1",
        name: "Task HITL",
        status: "awaitingInput",
        workspaceId: TASK.workspaceId,
        createdAt: 0n,
        updatedAt: 0n,
      },
      {
        id: "run-task-pending",
        projectId: PROJECT.id,
        workflowId: "wf-task-pending",
        snapshotId: "snap-task-pending",
        version: "v1",
        name: "Task pending",
        status: "pending",
        workspaceId: TASK.workspaceId,
        createdAt: 0n,
        updatedAt: 0n,
      },
    ];
    renderSidebar(state);

    await waitFor(() => {
      expect(treeRow("Green run")).not.toBeNull();
      expect(treeRow("Task pending")).not.toBeNull();
    });

    await user.click(
      screen.getByRole("button", {
        name: /筛选工作流状态|Filter workflow status/,
      }),
    );
    const awaitingOption = await screen.findByRole("menuitemradio", {
      name: /等待参与|Awaiting input/,
    });
    expect(awaitingOption.querySelector(".bg-amber-500")).not.toBeNull();
    expect(
      screen
        .getByRole("menuitemradio", { name: /失败|Failed/ })
        .querySelector(".bg-rose-500"),
    ).not.toBeNull();
    expect(
      screen
        .getByRole("menuitemradio", { name: /全部状态|All statuses/ })
        .querySelector(".rounded-full"),
    ).toBeNull();
    await user.click(awaitingOption);

    await waitFor(() => {
      expect(treeRow("HITL run")).not.toBeNull();
      expect(treeRow("Task HITL")).not.toBeNull();
      expect(treeRow("Green run")).toBeNull();
      expect(treeRow("Task pending")).toBeNull();
    });
    expect(
      useUiStore.getState().workflowRunStatusFilterByProjectId[PROJECT.id],
    ).toBe("awaiting_input");
  });

  it("keeps search and status filters combined on workflow rows", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    state.workflowRuns = [
      {
        id: "run-needle-ok",
        projectId: PROJECT.id,
        workflowId: "wf-needle-ok",
        snapshotId: "snap-needle-ok",
        version: "v1",
        name: "Needle success",
        status: "succeeded",
        workspaceId: "workspace-p1",
        createdAt: 0n,
        updatedAt: 0n,
      },
      {
        id: "run-needle-fail",
        projectId: PROJECT.id,
        workflowId: "wf-needle-fail",
        snapshotId: "snap-needle-fail",
        version: "v1",
        name: "Needle failed",
        status: "failed",
        workspaceId: "workspace-p1",
        createdAt: 0n,
        updatedAt: 0n,
      },
      {
        id: "run-other",
        projectId: PROJECT.id,
        workflowId: "wf-other",
        snapshotId: "snap-other",
        version: "v1",
        name: "Other failed",
        status: "failed",
        workspaceId: "workspace-p1",
        createdAt: 0n,
        updatedAt: 0n,
      },
    ];
    renderSidebar(state);

    await waitFor(() => expect(treeRow("Needle success")).not.toBeNull());
    const search = screen.getByPlaceholderText(/搜索工作区|Search workspace/);
    await user.type(search, "Needle");
    await waitFor(() => {
      expect(treeRow("Needle success")).not.toBeNull();
      expect(treeRow("Needle failed")).not.toBeNull();
      expect(treeRow("Other failed")).toBeNull();
    });

    await user.click(
      screen.getByRole("button", {
        name: /筛选工作流状态|Filter workflow status/,
      }),
    );
    await user.click(
      await screen.findByRole("menuitemradio", { name: /失败|Failed/ }),
    );

    await waitFor(() => {
      expect(treeRow("Needle failed")).not.toBeNull();
      expect(treeRow("Needle success")).toBeNull();
      expect(treeRow("Other failed")).toBeNull();
    });
  });

  it("opens delete confirmation from the session context menu", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow(NEW_SESSION_LABEL)!,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /删除|Delete/ }),
    );

    expect(useUiStore.getState().deleteTarget).toEqual({
      kind: "session",
      id: SESSION.id,
      name: "新建会话",
      pending: 0,
      versions: [[SESSION.id, false]],
    });
  });

  it.each([SESSION, DIRECT_SESSION])(
    "keeps nested branches under their direct entry in $workspaceId",
    async (base) => {
      const state = workspaceWithOneSession();
      const root = { ...base, title: "Root conversation" };
      const b: Session = {
        ...base,
        id: "b",
        title: "Bravo",
        rootSessionId: base.id,
        parentSessionId: base.id,
        branchNumber: 1,
        forkKind: "after_turn",
      };
      const edit: Session = {
        ...b,
        id: "edit-b",
        entryId: "b",
        title: "Revised",
        forkKind: "edit",
        parentSessionId: "b",
        editAccepted: true,
      };
      const c: Session = {
        ...b,
        id: "c",
        title: "Charlie",
        parentSessionId: edit.id,
        branchNumber: 2,
      };
      state.sessions = [
        root,
        b,
        edit,
        c,
        { ...b, id: "d", title: "Delta", branchNumber: 3 },
      ];
      const user = userEvent.setup({ pointerEventsCheck: 0 });
      renderSidebar(state);
      const arrow = (name: string) =>
        screen.getByRole("button", {
          name: new RegExp(
            "(" + name + ".*分支|branches of " + name + ")",
            "i",
          ),
        });
      await screen.findByText("Root conversation");
      const selected =
        useWorkspaceSelectionStore.getState().selection.sessionId;
      // Section disclosure starts at 26px. Its children must indent, not outdent.
      expect(arrow("Root conversation").style.marginLeft).toBe("44px");
      arrow("Root conversation").focus();
      await user.keyboard("{Enter}");
      expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
        selected,
      );
      expect(arrow("Root conversation")).toHaveAttribute(
        "aria-expanded",
        "true",
      );
      expect(screen.queryByText(/Charlie/)).toBeNull();
      expect(arrow("Bravo").style.marginLeft).toBe("62px");
      arrow("Bravo").focus();
      await user.keyboard(" ");
      expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
        selected,
      );
      const select = (id: string) =>
        act(() => {
          const store = useWorkspaceSelectionStore.getState();
          if (base.workspaceId === TASK.workspaceId)
            store.selectSession(id, TASK.id, PROJECT.id);
          else store.selectSessionBeforeTask(id, PROJECT.id);
        });
      await user.click(screen.getByText(/Bravo/));
      expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
        b.id,
      );
      expect(arrow("Bravo")).toHaveAttribute("aria-expanded", "true");
      select(edit.id);
      expect(arrow("Revised")).toHaveAttribute("aria-expanded", "true");
      expect(screen.getByText(/Charlie/)).toBeVisible();
      select(b.id);
      expect(
        within(arrow("Root conversation").parentElement!).getByText("2"),
      ).toBeVisible();
      expect(
        within(arrow("Bravo").parentElement!).getByText("1"),
      ).toBeVisible();
      const leaf = screen
        .getByText(/Charlie/)
        .closest("button")!.parentElement!;
      expect(leaf.querySelector("[aria-expanded]")).toBeNull();
      expect(leaf.querySelector("span[title]")).toBeNull();
      expect(screen.getByText(/Charlie/)).toBeVisible();
      await user.click(arrow("Root conversation"));
      expect(screen.queryByText(/Bravo/)).toBeNull();
      await user.click(arrow("Root conversation"));
      expect(screen.getByText(/Charlie/)).toBeVisible();
      await user.click(arrow("Bravo"));
      await user.click(arrow("Root conversation"));
      const search = screen.getByPlaceholderText(/搜索工作区|Search workspace/);
      await user.type(search, "charlie");
      expect(await screen.findByText(/Charlie/)).toBeVisible();
      await user.clear(search);
      await waitFor(() =>
        expect(arrow("Root conversation")).toHaveAttribute(
          "aria-expanded",
          "false",
        ),
      );
      await user.click(arrow("Root conversation"));
      expect(arrow("Bravo")).toHaveAttribute("aria-expanded", "false");
    },
  );

  it.each([SESSION, DIRECT_SESSION])(
    "does not collapse surviving peers into one another in $workspaceId",
    async (base) => {
      const state = workspaceWithOneSession();
      const b: Session = {
        ...base,
        id: "b",
        title: "Bravo",
        rootSessionId: "gone",
        parentSessionId: "gone",
        branchNumber: 1,
        forkKind: "after_turn",
      };
      state.sessions = [
        b,
        { ...b, id: "d", branchNumber: 3, title: "Delta" },
        {
          ...b,
          id: "c",
          parentSessionId: "b",
          branchNumber: 2,
          title: "Charlie",
        },
      ];
      renderSidebar(state);
      expect(await screen.findByText(/Delta/)).toBeVisible();
      for (const title of [/Bravo/, /Delta/]) {
        const row = screen.getByText(title).closest("button")!.parentElement!;
        expect(
          within(row).getByText(appI18n.t("sidebar.branchSourceUnavailable")),
        ).toBeVisible();
      }
      const arrow = screen.getByRole("button", {
        name: /Bravo.*分支|branches of Bravo/i,
      });
      const user = userEvent.setup({ pointerEventsCheck: 0 });
      await user.click(arrow);
      expect(screen.getByText(/Charlie/)).toBeVisible();
      await user.click(arrow);
      expect(screen.getByText(/Delta/)).toBeVisible();
      expect(screen.queryByText(/Charlie/)).toBeNull();
    },
  );

  it.each([SESSION, DIRECT_SESSION])(
    "searches only rendered entry titles in $workspaceId",
    async (base) => {
      const state = workspaceWithOneSession();
      const root = { ...base, title: "Root conversation" };
      const b: Session = {
        ...base,
        id: "b",
        title: "Old title",
        forkKind: "after_turn",
        forkTurn: 8,
        parentSessionId: base.id,
        branchNumber: 1,
      };
      const edited: Session = {
        ...b,
        id: "edited",
        entryId: b.id,
        editAccepted: true,
        forkKind: "edit",
        title: null,
      };
      state.sessions = [
        root,
        b,
        edited,
        { ...b, id: "c", title: null, branchNumber: 2, forkTurn: 12 },
      ];
      const store = useWorkspaceSelectionStore.getState();
      if (base.workspaceId === TASK.workspaceId)
        store.selectSession(edited.id, TASK.id, PROJECT.id);
      else store.selectSessionBeforeTask(edited.id, PROJECT.id);
      renderSidebar(state);
      await screen.findByText("Root conversation");
      const search = screen.getByPlaceholderText(/搜索工作区|Search workspace/);
      const filter = (value: string) =>
        fireEvent.change(search, { target: { value } });
      filter("Old title");
      expect(screen.queryByText("Root conversation")).toBeNull();
      filter(appI18n.t("chat.branch.fromTurn", { turn: 8 }));
      expect(screen.queryByText("Root conversation")).toBeNull();
      filter(appI18n.t("chat.branch.fromTurn", { turn: 12 }));
      expect(
        await screen.findByText(
          "02 · " + appI18n.t("chat.branch.fromTurn", { turn: 12 }),
        ),
      ).toBeVisible();
      expect(
        screen.getByText("01 · " + appI18n.t("sidebar.newSession")),
      ).toBeVisible();
    },
  );

  it("keeps the pending marker, count and archive action on a nested long title", async () => {
    const state = workspaceWithOneSession();
    const root = { ...SESSION, title: "测试主会话" };
    const child: Session = {
      ...SESSION,
      id: "pending-branch",
      title: "嵌套分支：检查远程项目的依赖和权限并生成完整报告",
      parentSessionId: root.id,
      rootSessionId: root.id,
      branchNumber: 1,
      forkKind: "after_turn",
    };
    state.sessions = [
      root,
      child,
      {
        ...child,
        id: "leaf",
        parentSessionId: child.id,
        title: "叶子会话",
        branchNumber: 2,
      },
    ];
    const { chatStore } = renderSidebar(state);
    const user = userEvent.setup({ pointerEventsCheck: 0 });
    await user.click(
      await screen.findByRole("button", {
        name: /测试主会话.*分支|branches of 测试主会话/i,
      }),
    );
    act(() => {
      chatStore.setState({
        conversations: {
          [child.id]: conversation({
            pendingPermissions: [
              {
                permissionRequestId: "check",
                toolCall: { toolCallId: "check" },
                options: [],
              },
            ],
          }),
        },
      });
    });
    const button = screen.getByText(/01 · 嵌套分支/).closest("button")!;
    act(() => button.focus());
    expect(button).toHaveFocus();
    const row = within(button.parentElement!);
    expect(
      row.getByRole("img", { name: appI18n.t("sidebar.interactionRequired") }),
    ).toBeVisible();
    expect(row.getByText("1")).toBeVisible();
    expect(
      row.getByRole("button", { name: appI18n.t("sidebar.archive") }),
    ).toBeInTheDocument();
  });

  it.each([SESSION, DIRECT_SESSION])(
    "keeps a child independent when only its middle parent is missing in $workspaceId",
    async (base) => {
      const state = workspaceWithOneSession();
      const root = { ...base, title: "Root conversation" };
      const c: Session = {
        ...base,
        id: "c",
        title: "Charlie",
        parentSessionId: "b",
        rootSessionId: base.id,
        forkKind: "after_turn",
        branchNumber: 2,
      };
      state.sessions = [
        root,
        c,
        {
          ...c,
          id: "d",
          title: "Delta",
          parentSessionId: base.id,
          branchNumber: 3,
        },
      ];
      renderSidebar(state);
      const child = (await screen.findByText(/Charlie/)).closest("button")!;
      expect(
        within(child).getByText(appI18n.t("sidebar.branchSourceUnavailable")),
      ).toBeVisible();
      expect(screen.queryByText(/Delta/)).toBeNull();
      const parent = screen
        .getByText("Root conversation")
        .closest("button")!.parentElement!;
      expect(within(parent).getByText("1")).toBeVisible();
      const user = userEvent.setup({ pointerEventsCheck: 0 });
      await user.click(child);
      expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
        "c",
      );
    },
  );
  it("shows a single active edit row and numbers only explicit branches", async () => {
    const state = workspaceWithOneSession();
    const original = { ...SESSION, title: "Original question" };
    state.sessions = [
      original,
      {
        ...original,
        id: "edit",
        forkKind: "edit",
        entryId: original.id,
        editedFromId: original.id,
        parentSessionId: original.id,
        editAccepted: true,
        title: "New question",
      },
      {
        ...original,
        id: "pending",
        forkKind: "edit",
        entryId: original.id,
        editedFromId: original.id,
        parentSessionId: original.id,
        editAccepted: false,
        title: "Pending question",
      },
      {
        ...original,
        id: "branch",
        rootSessionId: original.id,
        parentSessionId: original.id,
        forkKind: "after_turn",
        branchNumber: 1,
        title: "Another path",
      },
    ];
    renderSidebar(state);
    expect(await screen.findByText("Original question")).toBeInTheDocument();
    expect(screen.queryByText("New question")).toBeNull();
    expect(screen.queryByText("Pending question")).toBeNull();
    const user = userEvent.setup({ pointerEventsCheck: 0 });
    await user.click(
      await screen.findByRole("button", { name: /分支|Branches/i }),
    );
    expect(await screen.findByText("01 · Another path")).toBeInTheDocument();
  });

  it("opens run dialog state when a workflow template is chosen", async () => {
    const user = userEvent.setup({ pointerEventsCheck: 0 });
    const state = workspaceWithOneSession();
    state.workflows = [
      mockPublishedWorkflow("wf1", "Deploy bot"),
      mockDraftWorkflow("wf2", "Unpublished draft"),
    ];
    renderSidebar(state);

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await user.click(
      await screen.findByRole("button", {
        name: /在此项目中新建|Create in this project/,
      }),
    );
    await user.hover(
      await screen.findByRole("button", {
        name: /运行工作流|Run workflow/,
      }),
    );
    await user.click(
      await screen.findByRole("button", {
        name: /运行工作流|Run workflow/,
      }),
    );
    expect(
      screen.queryByRole("button", { name: "Unpublished draft" }),
    ).toBeNull();
    await user.click(await screen.findByRole("button", { name: /Deploy bot/ }));

    expect(useUiStore.getState().dialog).toEqual({
      kind: "runWorkflow",
      projectId: PROJECT.id,
      workspaceId: "workspace-p1",
      workflowId: "wf1",
      workflowName: "Deploy bot",
    });
  });

  it("targets the Task Workspace when a workflow is chosen from its plus menu", async () => {
    const user = userEvent.setup({ pointerEventsCheck: 0 });
    const state = workspaceWithOneSession();
    state.workflows = [mockPublishedWorkflow("wf1", "Task review")];
    renderSidebar(state);

    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());
    await user.click(
      within(treeRowShell(TASK.title)).getByRole("button", {
        name: /在此任务中新建|Create in this task/,
      }),
    );
    await user.hover(
      await screen.findByRole("button", {
        name: /运行工作流|Run workflow/,
      }),
    );
    await user.click(
      await screen.findByRole("button", { name: /Task review/ }),
    );

    expect(useUiStore.getState().dialog).toEqual({
      kind: "runWorkflow",
      projectId: PROJECT.id,
      workspaceId: TASK.workspaceId,
      taskId: TASK.id,
      workflowId: "wf1",
      workflowName: "Task review",
    });
  });

  it("moves focus into the workflow search when opened from the keyboard", async () => {
    const user = userEvent.setup({ pointerEventsCheck: 0 });
    const state = workspaceWithOneSession();
    state.workflows = [mockPublishedWorkflow("wf1", "Deploy bot")];
    renderSidebar(state);

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await user.click(
      await screen.findByRole("button", {
        name: /在此项目中新建|Create in this project/,
      }),
    );
    const workflowButton = await screen.findByRole("button", {
      name: /运行工作流|Run workflow/,
    });
    workflowButton.focus();
    await user.keyboard("{Enter}");

    expect(
      await screen.findByRole("textbox", {
        name: /搜索工作流模板|Search workflow templates/,
      }),
    ).toHaveFocus();
  });

  it("shows the published version on workflow templates and filters by it", async () => {
    const user = userEvent.setup({ pointerEventsCheck: 0 });
    const state = workspaceWithOneSession();
    state.workflows = [
      mockPublishedWorkflow("wf1", "Deploy bot", "v3"),
      mockPublishedWorkflow("wf2", "Review bot", "v1"),
    ];
    renderSidebar(state);

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await user.click(
      await screen.findByRole("button", {
        name: /在此项目中新建|Create in this project/,
      }),
    );
    await user.hover(
      await screen.findByRole("button", {
        name: /运行工作流|Run workflow/,
      }),
    );
    expect(
      within(
        await screen.findByRole("button", { name: /Deploy bot/ }),
      ).getByText("v3"),
    ).not.toBeNull();

    await user.type(
      await screen.findByRole("textbox", {
        name: /搜索工作流模板|Search workflow templates/,
      }),
      "v3",
    );

    expect(screen.queryByRole("button", { name: /Review bot/ })).toBeNull();
    expect(screen.getByRole("button", { name: /Deploy bot/ })).not.toBeNull();
  });

  it("marks workflows whose source plugin is uninstalled in the create-run menu without blocking runs, and clears on reinstall", async () => {
    const user = userEvent.setup({ pointerEventsCheck: 0 });
    const pluginState = createPluginMemory();
    pluginState.installedPlugins = [];
    const state = workspaceWithOneSession();
    state.workflows = [
      mockPublishedWorkflow(
        "wf-uninstalled",
        "Deploy bot",
        "v1",
        "official/ora.deploy-pack",
      ),
      mockPublishedWorkflow("wf-local", "Local bot", "v2", null),
    ];
    const queryClient = createTestQueryClient();
    const client = createTestClient({
      ...createFixtureHandlers(state),
      ...pluginHandlers(pluginState),
    });
    renderSidebar(state, undefined, client, queryClient);

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await user.click(
      await screen.findByRole("button", {
        name: /在此项目中新建|Create in this project/,
      }),
    );
    await user.hover(
      await screen.findByRole("button", {
        name: /运行工作流|Run workflow/,
      }),
    );
    await user.click(
      await screen.findByRole("button", {
        name: /运行工作流|Run workflow/,
      }),
    );

    const deployButton = await screen.findByRole("button", {
      name: /Deploy bot/,
    });
    const localButton = screen.getByRole("button", { name: /Local bot/ });
    expect(
      await within(deployButton).findByText(
        /来源插件已卸载|Source plugin uninstalled/,
      ),
    ).toBeVisible();
    expect(
      within(localButton).queryByText(
        /来源插件已卸载|Source plugin uninstalled/,
      ),
    ).toBeNull();

    // Clicking the marked workflow still opens the run creation dialog cleanly.
    await user.click(deployButton);
    expect(useUiStore.getState().dialog).toEqual({
      kind: "runWorkflow",
      projectId: PROJECT.id,
      workspaceId: "workspace-p1",
      workflowId: "wf-uninstalled",
      workflowName: "Deploy bot",
    });

    // Reinstalling the same canonical plugin id clears the badge from the picker.
    pluginState.installedPlugins.push({
      id: "official/ora.deploy-pack",
      namespace: "official",
      name: "ora.deploy-pack",
      displayName: "Deploy Pack",
      version: "1.0.0",
      description: "Deploy workflows",
      homepage: null,
      license: null,
      origin: { kind: "official" },
      kind: "workflow",
      logo: null,
      installationValidity: { validity: "valid" },
      configuration: { state: "not_declared" },
      runtime: "stopped",
    });
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: pluginKeys.installedPlugins,
      });
    });

    await user.click(
      await screen.findByRole("button", {
        name: /在此项目中新建|Create in this project/,
      }),
    );
    await user.hover(
      await screen.findByRole("button", {
        name: /运行工作流|Run workflow/,
      }),
    );
    await user.click(
      await screen.findByRole("button", {
        name: /运行工作流|Run workflow/,
      }),
    );

    const restoredButton = await screen.findByRole("button", {
      name: /Deploy bot/,
    });
    await waitFor(() =>
      expect(
        within(restoredButton).queryByText(
          /来源插件已卸载|Source plugin uninstalled/,
        ),
      ).toBeNull(),
    );
  });

  it("renames a session from the context menu", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    renderSidebar(state);

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow(NEW_SESSION_LABEL)!,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /重命名|Rename/ }),
    );
    const input = await screen.findByRole("textbox", {
      name: /重命名|Rename/,
    });
    fireEvent.change(input, { target: { value: "Review auth" } });
    fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() => expect(state.sessions[0]?.title).toBe("Review auth"));
    await waitFor(() => expect(treeRow("Review auth")).not.toBeNull());
  });

  it("keeps an in-progress rename draft if Rename is chosen again", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    renderSidebar(state);

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow(NEW_SESSION_LABEL)!,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /重命名|Rename/ }),
    );
    const input = await screen.findByRole("textbox", {
      name: /重命名|Rename/,
    });
    fireEvent.change(input, { target: { value: "In progress" } });
    await user.pointer({
      keys: "[MouseRight>]",
      target: input,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /重命名|Rename/ }),
    );

    expect(
      await screen.findByRole("textbox", { name: /重命名|Rename/ }),
    ).toHaveValue("In progress");
  });

  it("does not commit a session rename while IME is composing", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    renderSidebar(state);

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow(NEW_SESSION_LABEL)!,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /重命名|Rename/ }),
    );
    const input = await screen.findByRole("textbox", {
      name: /重命名|Rename/,
    });
    fireEvent.change(input, { target: { value: "zhong" } });
    fireEvent.keyDown(input, { key: "Enter", isComposing: true });

    expect(state.sessions[0]?.title).toBeNull();
    expect(
      await screen.findByRole("textbox", { name: /重命名|Rename/ }),
    ).not.toBeNull();
  });

  it("does not persist twice when blur follows a successful Enter", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const rename = vi.fn(clientHandlers.renameSession!);
    clientHandlers.renameSession = rename;
    renderSidebar(state, undefined, client);

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow(NEW_SESSION_LABEL)!,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /重命名|Rename/ }),
    );
    const input = await screen.findByRole("textbox", {
      name: /重命名|Rename/,
    });
    fireEvent.change(input, { target: { value: "Review auth" } });
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.blur(input);

    await waitFor(() => expect(state.sessions[0]?.title).toBe("Review auth"));
    expect(rename).toHaveBeenCalledTimes(1);
  });

  it("cancels session rename on Escape without persisting", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    renderSidebar(state);

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow(NEW_SESSION_LABEL)!,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /重命名|Rename/ }),
    );
    const input = await screen.findByRole("textbox", {
      name: /重命名|Rename/,
    });
    fireEvent.change(input, { target: { value: "Nope" } });
    fireEvent.keyDown(input, { key: "Escape" });

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    expect(state.sessions[0]?.title).toBeNull();
  });

  it("rejects an overlong session title without persisting", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    renderSidebar(state);

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow(NEW_SESSION_LABEL)!,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /重命名|Rename/ }),
    );
    const input = await screen.findByRole("textbox", {
      name: /重命名|Rename/,
    });
    fireEvent.change(input, { target: { value: "x".repeat(256) } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(state.sessions[0]?.title).toBeNull();
    expect(
      await screen.findByRole("textbox", { name: /重命名|Rename/ }),
    ).not.toBeNull();
  });

  it("keeps the rename editor open when persisting the title fails", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    clientHandlers.renameSession = async () => {
      throw new LocalTransportError("tauri_invoke_failure", "offline");
    };
    renderSidebar(state, undefined, client);

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow(NEW_SESSION_LABEL)!,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /重命名|Rename/ }),
    );
    const input = await screen.findByRole("textbox", {
      name: /重命名|Rename/,
    });
    fireEvent.change(input, { target: { value: "Review auth" } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(state.sessions[0]?.title).toBeNull();
    expect(
      await screen.findByRole("textbox", { name: /重命名|Rename/ }),
    ).not.toBeNull();
  });

  it("renames a project from the context menu without opening a dialog", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    renderSidebar(state);

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow(PROJECT.name)!,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /重命名|Rename/ }),
    );

    expect(useUiStore.getState().dialog).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();
    const input = await screen.findByRole("textbox", {
      name: /重命名|Rename/,
    });
    fireEvent.change(input, { target: { value: "Ora Cloud" } });
    fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() => expect(state.projects[0]?.name).toBe("Ora Cloud"));
    await waitFor(() => expect(treeRow("Ora Cloud")).not.toBeNull());
  });

  it("renames a worktree from the context menu without status options", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const update = vi.fn(clientHandlers.updateTask!);
    clientHandlers.updateTask = update;
    renderSidebar(state, undefined, client);

    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow(TASK.title)!,
    });
    expect(screen.queryByRole("menuitem", { name: /编辑|Edit/ })).toBeNull();
    await user.click(
      await screen.findByRole("menuitem", { name: /重命名|Rename/ }),
    );

    expect(useUiStore.getState().dialog).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("combobox", { name: /状态|Status/ })).toBeNull();
    const input = await screen.findByRole("textbox", {
      name: /重命名|Rename/,
    });
    fireEvent.change(input, { target: { value: "Auth worktree" } });
    fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() => expect(state.tasks[0]?.title).toBe("Auth worktree"));
    expect(state.tasks[0]).toEqual({
      ...TASK,
      title: "Auth worktree",
    });
    expect(update.mock.calls[0]?.[0]).toEqual({
      taskId: TASK.id,
      title: "Auth worktree",
    });
    await waitFor(() => expect(treeRow("Auth worktree")).not.toBeNull());
  });

  it("renames a workflow run from the context menu without opening a dialog", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    const baseClientHandlers: TestHandlers = createFixtureHandlers(state);
    const baseClient = createTestClient(baseClientHandlers);
    const renameCalls: string[] = [];
    const client: ContractsClient = createTestClient({
      ...baseClientHandlers,
      renameWorkflowRun: async (request, options) => {
        renameCalls.push(request.name);
        return baseClient.workflowRun.rename(request, options);
      },
    });
    state.tasks = [
      TASK,
      {
        id: "wt1",
        projectId: PROJECT.id,
        workspaceId: "workspace-wt1",
        title: "Workflow host",
      },
    ];
    state.workflowRuns = [
      {
        id: "run1",
        projectId: PROJECT.id,
        workflowId: "wf1",
        snapshotId: "snap1",
        version: "v1",
        name: "Review bot",
        status: "pending",
        workspaceId: "workspace-wt1",
        createdAt: 0n,
        updatedAt: 0n,
      },
    ];
    renderSidebar(state, undefined, client);

    await waitFor(() => expect(treeRow("Review bot")).not.toBeNull());
    await user.pointer({
      keys: "[MouseRight>]",
      target: treeRow("Review bot")!,
    });
    await user.click(
      await screen.findByRole("menuitem", { name: /重命名|Rename/ }),
    );

    expect(useUiStore.getState().dialog).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();
    const input = await screen.findByRole("textbox", {
      name: /重命名|Rename/,
    });
    await user.clear(input);
    await user.type(input, "Review bot v2");
    await user.keyboard("{Enter}");

    await waitFor(() => expect(renameCalls).toEqual(["Review bot v2"]));
    await waitFor(() =>
      expect(state.workflowRuns[0]?.name).toBe("Review bot v2"),
    );
    await waitFor(() => expect(treeRow("Review bot v2")).not.toBeNull());
  });

  // Regression: selecting a row used to re-expand its ancestors, so the first
  // click on an expanded row selected and silently re-opened it, and only the
  // second click appeared to collapse anything.
  it("collapses a project on the first click, not the second", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());

    await user.click(treeRow(PROJECT.name)!);

    expect(treeRow(TASK.title)).toBeNull();
    expect(useUiStore.getState().expandedProjects.has(PROJECT.id)).toBe(false);
  });

  it("collapses a worktree on the first click, not the second", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());

    await user.click(treeRow(TASK.title)!);

    expect(treeRow(NEW_SESSION_LABEL)).toBeNull();
    expect(useUiStore.getState().expandedTasks.has(TASK.id)).toBe(false);
  });

  it("re-expands a collapsed project while its label tooltip is visible", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());

    const projectRow = treeRow(PROJECT.name)!;
    await user.click(projectRow);
    expect(treeRow(TASK.title)).toBeNull();

    await user.unhover(projectRow);
    await user.hover(projectRow);
    expect(
      await screen.findByRole("tooltip", { hidden: true }),
    ).toHaveTextContent(PROJECT.name);
    await user.click(treeRow(PROJECT.name)!);

    expect(treeRow(TASK.title)).not.toBeNull();
  });

  // First collapse unmounts; after a reopen, collapse hides instead of remounting.
  it("unmounts on the first collapse and retains after a reopen", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());

    await user.click(treeRow(PROJECT.name)!);
    expect(treeRow(TASK.title)).toBeNull();
    const navigation = within(screen.getByRole("navigation"));
    expect(navigation.queryByText(TASK.title)).toBeNull();

    await user.click(treeRow(PROJECT.name)!);
    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());

    await user.click(treeRow(PROJECT.name)!);
    expect(treeRow(TASK.title)).toBeNull();
    expect(navigation.getByText(TASK.title).closest("[hidden]")).not.toBeNull();
  });

  it("keeps a previously collapsed project collapsed after hydrate", async () => {
    useUiStore.setState({
      expandedProjects: new Set(),
      expandedTasks: new Set(),
      treeExpansionBootstrapped: true,
    });
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    expect(treeRow(TASK.title)).toBeNull();
    expect(useUiStore.getState().expandedProjects.has(PROJECT.id)).toBe(false);
  });

  it("bubbles selection hint to collapsed ancestors and clears it on expand", async () => {
    const user = userEvent.setup();
    useUiStore.setState({
      expandedProjects: new Set([PROJECT.id]),
      expandedTasks: new Set([TASK.id]),
      treeExpansionBootstrapped: true,
    });
    useWorkspaceSelectionStore
      .getState()
      .selectSession(SESSION.id, TASK.id, PROJECT.id);
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    expect(treeRowShell(PROJECT.name).dataset.selectionHint).toBeUndefined();
    expect(treeRowShell(TASK.title).dataset.selectionHint).toBeUndefined();

    await user.click(treeRow(TASK.title)!);
    expect(useUiStore.getState().expandedTasks.has(TASK.id)).toBe(false);
    expect(treeRow(NEW_SESSION_LABEL)).toBeNull();
    expect(treeRowShell(TASK.title).dataset.selectionHint).toBe("true");
    expect(treeRowShell(PROJECT.name).dataset.selectionHint).toBeUndefined();
    expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
      SESSION.id,
    );

    await user.click(treeRow(PROJECT.name)!);
    expect(useUiStore.getState().expandedProjects.has(PROJECT.id)).toBe(false);
    expect(treeRow(TASK.title)).toBeNull();
    expect(treeRowShell(PROJECT.name).dataset.selectionHint).toBe("true");
    expect(useWorkspaceSelectionStore.getState().selection.sessionId).toBe(
      SESSION.id,
    );

    await user.click(treeRow(PROJECT.name)!);
    await waitFor(() => expect(treeRow(TASK.title)).not.toBeNull());
    expect(treeRowShell(PROJECT.name).dataset.selectionHint).toBeUndefined();
    expect(treeRowShell(TASK.title).dataset.selectionHint).toBe("true");

    await user.click(treeRow(TASK.title)!);
    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    expect(treeRowShell(TASK.title).dataset.selectionHint).toBeUndefined();
  });

  it("does not show a selection hint when the project itself is selected", async () => {
    useUiStore.setState({
      expandedProjects: new Set(),
      expandedTasks: new Set(),
      treeExpansionBootstrapped: true,
    });
    useWorkspaceSelectionStore.getState().selectProject(PROJECT.id);
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(PROJECT.name)).not.toBeNull());
    expect(treeRowShell(PROJECT.name).dataset.selectionHint).toBeUndefined();
    expect(
      treeRowShell(PROJECT.name).className.includes("bg-sidebar-accent "),
    ).toBe(true);
  });

  it("does not seal first-run bootstrap when the tree query fails", async () => {
    const state = workspaceWithOneSession();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    vi.spyOn(clientHandlers, "listProjects").mockRejectedValue(
      new LocalTransportError("tauri_invoke_failure", "projects unavailable"),
    );
    renderSidebar(state, undefined, client);

    await waitFor(() =>
      expect(
        screen.getByText(/projects unavailable|调用失败|tauri/i),
      ).toBeTruthy(),
    );
    expect(useUiStore.getState().treeExpansionBootstrapped).toBe(false);
    expect(useUiStore.getState().expandedProjects.size).toBe(0);
  });

  // Matches the working-indicator aria-label in either shipped locale.
  const workingIndicator = () => screen.queryByLabelText(/运行中|Running/);

  it("shows no working indicator for a session whose process is alive but idle", async () => {
    // SESSION.status is "running" - the process is up - yet no turn is in flight.
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    expect(workingIndicator()).toBeNull();
  });

  it("uses the same circle chat icon for direct chats and worktree sessions", async () => {
    const state = createFixtureState();
    state.projects = [PROJECT];
    state.tasks = [TASK];
    state.sessions = [
      SESSION,
      {
        id: "s2",
        workspaceId: "workspace-p1",
        agentRef: AGENT_REF.opencode,
        status: "running",
        title: "Direct chat",
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      },
    ];
    renderSidebar(state);

    await waitFor(() => expect(treeRow("Direct chat")).not.toBeNull());
    expect(
      screen.getByLabelText(/Git 工作树任务|Git worktree task/),
    ).not.toBeNull();
    expect(screen.getAllByLabelText(/^会话$|^Session$/)).toHaveLength(2);
  });

  it("uses the persisted session title and ignores chat metadata for the row label", async () => {
    const state = workspaceWithOneSession();
    state.sessions = [{ ...SESSION, title: "Review auth flow" }];
    const store = createChatStore(
      createTestClient(createFixtureHandlers(createFixtureState())).session,
    );
    const { chatStore } = renderSidebar(state, store);

    act(() =>
      chatStore.setState({
        conversations: {
          [SESSION.id]: conversation({ sessionTitle: "Stale chat metadata" }),
        },
      }),
    );

    await waitFor(() => expect(treeRow("Review auth flow")).not.toBeNull());
    expect(treeRow("Stale chat metadata")).toBeNull();
  });

  it("reveals the full session title in a right-side tooltip on hover", async () => {
    const user = userEvent.setup();
    const title = "文件树右键菜单以及一段足够长会被侧栏截断的会话标题内容";
    const state = workspaceWithOneSession();
    state.sessions = [{ ...SESSION, title }];
    renderSidebar(state);

    const row = await waitFor(() => {
      const found = treeRow(title);
      expect(found).not.toBeNull();
      return found!;
    });
    expect(screen.queryByRole("tooltip", { hidden: true })).toBeNull();

    await user.hover(row);
    expect(
      await screen.findByRole("tooltip", { hidden: true }),
    ).toHaveTextContent(title);
  });

  it("searches persisted titles but not agent labels or the localized fallback", async () => {
    const user = userEvent.setup();
    const state = workspaceWithOneSession();
    state.sessions = [{ ...SESSION, title: "Review auth flow" }];
    renderSidebar(state);

    const search = screen.getByPlaceholderText(/搜索工作区|Search workspace/);
    await user.type(search, "Review auth flow");
    await waitFor(() => expect(treeRow("Review auth flow")).not.toBeNull());

    await user.clear(search);
    await user.type(search, "OpenCode");
    await waitFor(() =>
      expect(screen.getByText(/未找到项目|No projects found/)).not.toBeNull(),
    );

    await user.clear(search);
    await user.type(search, NEW_SESSION_LABEL.split("|")[0]!);
    await waitFor(() =>
      expect(screen.getByText(/未找到项目|No projects found/)).not.toBeNull(),
    );
  });

  it("reacts to structured draft title changes while search is active", async () => {
    const user = userEvent.setup();
    const draftId = useDraftSessionsStore
      .getState()
      .ensureEmptyDraft({ projectId: PROJECT.id, taskId: null });
    useDraftSessionsStore
      .getState()
      .updateContent(draftId, { text: "Needle draft" });
    renderSidebar(workspaceWithOneSession());

    const search = screen.getByPlaceholderText(/搜索工作区|Search workspace/);
    await user.type(search, "Needle draft");
    expect(treeRow(PROJECT.name)).not.toBeNull();

    act(() => {
      useDraftSessionsStore
        .getState()
        .updateContent(draftId, { text: "Different title" });
    });
    await waitFor(() =>
      expect(screen.getByText(/未找到项目|No projects found/)).not.toBeNull(),
    );
  });

  it("shows the working indicator only while the session is responding", async () => {
    const store = createChatStore(
      createTestClient(createFixtureHandlers(createFixtureState())).session,
    );
    const { chatStore } = renderSidebar(workspaceWithOneSession(), store);
    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());

    act(() =>
      chatStore.setState({
        conversations: { [SESSION.id]: conversation({ isResponding: true }) },
      }),
    );
    await waitFor(() => expect(workingIndicator()).not.toBeNull());

    act(() =>
      chatStore.setState({
        conversations: { [SESSION.id]: conversation({ isResponding: false }) },
      }),
    );
    await waitFor(() => expect(workingIndicator()).toBeNull());
  });

  it("hides the working indicator while session history is still loading", async () => {
    const store = createChatStore(
      createTestClient(createFixtureHandlers(createFixtureState())).session,
    );
    const { chatStore } = renderSidebar(workspaceWithOneSession(), store);
    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());

    act(() =>
      chatStore.setState({
        conversations: {
          [SESSION.id]: conversation({
            isLoading: true,
            isResponding: true,
            isLoaded: false,
          }),
        },
      }),
    );
    await waitFor(() => expect(workingIndicator()).toBeNull());

    act(() =>
      chatStore.setState({
        conversations: {
          [SESSION.id]: conversation({
            isLoading: false,
            isResponding: true,
            isLoaded: true,
          }),
        },
      }),
    );
    await waitFor(() => expect(workingIndicator()).not.toBeNull());
  });

  // Matches the unread-mark aria-label in either shipped locale.
  const unreadMark = () => screen.queryByLabelText(/有未读更新|Unread/);

  it("shows an unread mark for an idle session flagged unread", async () => {
    useUnreadSessionsStore.setState({ unread: new Set([SESSION.id]) });
    renderSidebar(workspaceWithOneSession());

    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());
    expect(unreadMark()).not.toBeNull();
    // The working animation is a distinct, higher-priority state.
    expect(workingIndicator()).toBeNull();
  });

  it("prefers the working animation over the unread mark while responding", async () => {
    useUnreadSessionsStore.setState({ unread: new Set([SESSION.id]) });
    const store = createChatStore(
      createTestClient(createFixtureHandlers(createFixtureState())).session,
    );
    const { chatStore } = renderSidebar(workspaceWithOneSession(), store);
    await waitFor(() => expect(treeRow(NEW_SESSION_LABEL)).not.toBeNull());

    act(() =>
      chatStore.setState({
        conversations: { [SESSION.id]: conversation({ isResponding: true }) },
      }),
    );

    await waitFor(() => expect(workingIndicator()).not.toBeNull());
    expect(unreadMark()).toBeNull();
  });

  it("opens the workflow editor from the action stack and returns with Back", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await user.click(
      await screen.findByRole("button", {
        name: /^工作流( Alpha)?$|^Workflows( Alpha)?$/,
      }),
    );

    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
    expect(
      screen.queryByRole("button", { name: /新聊天|New chat/ }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByPlaceholderText(/搜索工作区|Search workspace/),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /返回|Back/ })).toBeDisabled();
    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
    // Drain the library query the list starts on mount so it cannot settle
    // after this test moves on and trip the stderr act() gate.
    await screen.findByPlaceholderText(/搜索工作流|Search workflows/);

    await act(() => {
      useWorkflowEditorStore.setState({
        actions: {
          select: async () => undefined,
          create: async () => true,
          copy: async () => true,
          rename: async () => true,
          delete: async () => undefined,
          openImport: () => undefined,
          exportFile: async () => undefined,
          saveDraft: async () => true,
          leave: async () => {
            useUiStore.getState().setWorkflowEditorOpen(false);
          },
        },
      });
    });

    await user.click(screen.getByRole("button", { name: /返回|Back/ }));

    expect(useUiStore.getState().workflowEditorOpen).toBe(false);
    expect(
      await screen.findByRole("button", { name: /新聊天|New chat/ }),
    ).toBeInTheDocument();
  });

  it("opens Scheduled Tasks from the action stack and returns with Back", async () => {
    const user = userEvent.setup();
    renderSidebar(workspaceWithOneSession());

    await user.click(
      await screen.findByRole("button", {
        name: /定时任务|Scheduled Tasks/,
      }),
    );

    expect(useUiStore.getState()).toMatchObject({
      scheduledTasksOpen: true,
      workflowEditorOpen: false,
    });
    expect(
      screen.queryByPlaceholderText(/搜索工作区|Search workspace/),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /返回|Back/ })).toBeEnabled();

    await user.click(screen.getByRole("button", { name: /返回|Back/ }));

    expect(useUiStore.getState().scheduledTasksOpen).toBe(false);
    expect(
      await screen.findByRole("button", { name: /新聊天|New chat/ }),
    ).toBeInTheDocument();
  });

  it("hides project-tree errors while the workflow editor owns the sidebar", async () => {
    const user = userEvent.setup();
    await act(() => appI18n.changeLanguage("zh-CN"));
    const state = workspaceWithOneSession();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    vi.spyOn(clientHandlers, "listProjects").mockRejectedValue(
      new LocalTransportError("tauri_invoke_failure", "projects unavailable"),
    );
    renderSidebar(state, undefined, client);

    expect(await screen.findByText("桌面命令调用失败。")).toBeInTheDocument();

    await user.click(
      await screen.findByRole("button", {
        name: /^工作流( Alpha)?$|^Workflows( Alpha)?$/,
      }),
    );

    expect(screen.queryByText("桌面命令调用失败。")).not.toBeInTheDocument();
  });

  it("does not start a new chat from Ctrl+N while the workflow editor is open", async () => {
    const user = userEvent.setup();
    await act(() => appI18n.changeLanguage("zh-CN"));
    useWorkspaceSelectionStore
      .getState()
      .selectSession(SESSION.id, TASK.id, PROJECT.id);
    renderSidebar(workspaceWithOneSession());

    await user.click(
      await screen.findByRole("button", {
        name: /^工作流( Alpha)?$|^Workflows( Alpha)?$/,
      }),
    );
    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
    const selection = useWorkspaceSelectionStore.getState().selection;

    fireEvent.keyDown(window, { key: "n", ctrlKey: true });

    expect(useDraftSessionsStore.getState().drafts).toHaveLength(0);
    expect(useWorkspaceSelectionStore.getState().selection).toEqual(selection);
    expect(useUiStore.getState().workflowEditorOpen).toBe(true);
  });

  it("opens Local sessions from the action stack, returns with Back, and suppresses Cmd/Ctrl+N", async () => {
    const user = userEvent.setup();
    await act(() => appI18n.changeLanguage("en-US"));
    useWorkspaceSelectionStore
      .getState()
      .selectSession(SESSION.id, TASK.id, PROJECT.id);
    const state = workspaceWithOneSession();
    const client = createTestClient({
      ...createFixtureHandlers(state),
      listNativeSessions: async () => ({ sessions: [], harnesses: [] }),
    });
    renderSidebar(state, undefined, client);

    await user.click(
      await screen.findByRole("button", {
        name: /Local sessions|本地会话/,
      }),
    );

    expect(useUiStore.getState()).toMatchObject({
      nativeSessionsOpen: true,
      scheduledTasksOpen: false,
      workflowEditorOpen: false,
    });
    // Wait for NativeSessionsSidebar query to settle so no pending updates escape act.
    expect(
      await screen.findByText(/No local sessions found\.|没有找到本地会话。/),
    ).toBeInTheDocument();
    expect(
      screen.queryByPlaceholderText(/Search workspace|搜索工作区/),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Back|返回/ })).toBeEnabled();

    const selection = useWorkspaceSelectionStore.getState().selection;
    fireEvent.keyDown(window, { key: "n", metaKey: true });
    fireEvent.keyDown(window, { key: "n", ctrlKey: true });
    expect(useDraftSessionsStore.getState().drafts).toHaveLength(0);
    expect(useWorkspaceSelectionStore.getState().selection).toEqual(selection);
    expect(useUiStore.getState().nativeSessionsOpen).toBe(true);

    await user.click(screen.getByRole("button", { name: /Back|返回/ }));

    expect(useUiStore.getState().nativeSessionsOpen).toBe(false);
    expect(
      await screen.findByRole("button", { name: /New chat|新聊天/ }),
    ).toBeInTheDocument();
  });
});

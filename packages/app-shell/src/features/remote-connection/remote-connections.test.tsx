import { StrictMode } from "react";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import { toast } from "@ora/ui";
import type {
  AnswerRemotePromptRequest,
  ListRunningRemoteOperationsResponse,
  RemoteCleaningProblem,
  RemoteConnection,
  RemoteConnectionDependent,
  RemoteConnectionFailure,
  RemotePrompt,
  RemoteServer,
  TestRemoteConnectionResponse,
} from "@ora/contracts";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { ChatStoreContext } from "../../chat-store-context";
import { ContractsClientContext } from "../../contracts-client-context";
import { remoteConnectionKeys } from "../../state/data/remote-connections";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { serverCommand } from "../../test/memory/remote-operations";
import { LoginPromptDialog } from "./login-prompt-dialog";
import { offerPassword } from "./typed-passwords";
import { RemoteConnectionSettings } from "./remote-connection-settings";

void appI18n;

const SERVER: RemoteServer = {
  architecture: "x86_64",
  kernel: "Linux 6.1",
  user: "alice",
  home: "/home/alice",
  privateDirectory: "/home/alice/.ora-remote",
  logoutCleanup: "endsProcesses",
  loginOutput: "",
};

const STEPS = [
  "checkConfig",
  "reach",
  "hostKey",
  "login",
  "checkSystem",
  "prepareHelper",
] as const;

const REFUSED: RemoteConnectionFailure = {
  step: "reach",
  reason: "connectionRefused",
  detail: "port 22: Connection refused",
  temporary: true,
};

/** What the host reports for a test that failed at one step, or passed. */
function reportOf(
  failure: RemoteConnectionFailure | null,
): TestRemoteConnectionResponse {
  const failed = STEPS.findIndex((step) => step === failure?.step);
  return {
    steps: STEPS.map((step, index) => ({
      step,
      outcome:
        failed === -1 || index < failed
          ? "passed"
          : index === failed
            ? "failed"
            : "notReached",
    })),
    failure,
    server: failure === null ? SERVER : null,
  };
}

function connectionOf(changes: Partial<RemoteConnection>): RemoteConnection {
  return {
    id: "c1",
    name: "Build server",
    host: "build.example",
    port: null,
    user: "alice",
    login: { kind: "password" },
    sshProgram: null,
    credentialSaved: false,
    state: { kind: "disconnected" },
    prompt: null,
    notice: null,
    ...changes,
  };
}

/** A host that keeps connections in memory and records what it was asked to do. */
function createHost(initial: RemoteConnection[]) {
  const host = {
    connections: initial,
    drafts: [] as RemoteConnection[],
    dependents: [] as RemoteConnectionDependent[],
    reports: [] as TestRemoteConnectionResponse[],
    calls: [] as string[],
    running: {
      operations: [],
      isCertain: true,
    } as ListRunningRemoteOperationsResponse,
    problems: [] as RemoteCleaningProblem[],
    mayRun: [] as string[],
    removesCredentials: true,
    answers: [] as AnswerRemotePromptRequest[],
    /** How many answers still get lost on the way, and those that did. */
    losesAnswers: 0,
    lostAnswers: [] as AnswerRemotePromptRequest[],
    /** What a test asks the person before it goes on. */
    asks: null as ((id: string) => Promise<void>) | null,
  };
  let created = 0;
  const record = (name: string) => async (request: { id: string }) => {
    host.calls.push(`${name} ${request.id}`);
    return {};
  };
  const handlers: TestHandlers = {
    listRemoteConnections: async () => ({
      connections: host.connections,
      drafts: host.drafts,
    }),
    draftRemoteConnection: async ({ replaces, ...request }) => {
      created += 1;
      const draft = connectionOf({ ...request, id: `new-${created}` });
      if (replaces !== null) host.calls.push(`replace ${replaces}`);
      host.drafts = [draft];
      return draft;
    },
    keepRemoteConnectionDraft: async ({ id }) => {
      host.calls.push(`keep ${id}`);
      const [draft] = host.drafts;
      if (draft?.id !== id) throw new Error(`no draft ${id}`);
      host.connections = [...host.connections, draft];
      host.drafts = [];
      return draft;
    },
    discardRemoteConnectionDraft: async ({ id }) => {
      host.calls.push(`discard ${id}`);
      host.drafts = host.drafts.filter((draft) => draft.id !== id);
      return {};
    },
    testRemoteConnection: async ({ id }) => {
      host.calls.push(`test ${id}`);
      if (host.asks !== null) await host.asks(id);
      return host.reports.shift() ?? reportOf(null);
    },
    listRunningRemoteOperations: async () => host.running,
    deleteRemoteConnection: async ({ id, cleanServer, evenIfInUse }) => {
      host.calls.push(
        `delete ${id}${cleanServer ? " and clean" : ""}${evenIfInUse ? " although in use" : ""}`,
      );
      if (host.dependents.length > 0 && !evenIfInUse)
        return { kind: "inUse", dependents: host.dependents };
      const problem = host.problems.shift();
      if (problem !== undefined) return { kind: "notCleaned", problem };
      host.connections = host.connections.filter((entry) => entry.id !== id);
      return {
        kind: "deleted",
        credentialRemoved: true,
        mayRun: host.mayRun,
      };
    },
    listRemoteConnectionDependents: async () => ({
      dependents: host.dependents,
    }),
    deleteSession: async ({ sessionId }) => {
      host.calls.push(`delete session ${sessionId}`);
      return { sessionId };
    },
    deleteProject: async ({ projectId }) => {
      host.calls.push(`delete project ${projectId}`);
      return { projectId };
    },
    setRemoteLogin: async ({ id, login }) => {
      host.calls.push(`login ${id} ${login.kind}`);
      return { credentialRemoved: host.removesCredentials };
    },
    changeRemoteAddress: async ({ id, host: address }) => {
      host.calls.push(`address ${id} ${address}`);
      return {
        kind: "kept",
        failure: {
          step: "hostKey",
          reason: "hostKeyChanged",
          detail: null,
          temporary: false,
        },
      };
    },
    connectRemote: record("connect"),
    disconnectRemote: record("disconnect"),
    answerRemotePrompt: async (request) => {
      if (host.losesAnswers > 0) {
        host.losesAnswers -= 1;
        host.lostAnswers.push(request);
        throw new Error("lost");
      }
      host.answers.push(request);
      const answered = (connection: RemoteConnection) =>
        connection.id === request.connectionId
          ? { ...connection, prompt: null }
          : connection;
      host.connections = host.connections.map(answered);
      host.drafts = host.drafts.map(answered);
      return {};
    },
  };
  return { host, client: createTestClient(handlers) };
}

async function renderPage(initial: RemoteConnection[]) {
  const { host, client } = createHost(initial);
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  render(
    <QueryClientProvider client={queryClient}>
      <ContractsClientContext.Provider value={client}>
        {/* Deleting a session along with a connection also drops what waits in its chat. */}
        <ChatStoreContext.Provider value={createChatStore(client.session)}>
          <AppI18nProvider>
            <RemoteConnectionSettings />
            <LoginPromptDialog />
          </AppI18nProvider>
        </ChatStoreContext.Provider>
      </ContractsClientContext.Provider>
    </QueryClientProvider>,
  );
  await waitFor(() =>
    expect(queryClient.getQueryData(remoteConnectionKeys.list)).toBeDefined(),
  );
  return { host, queryClient, user: userEvent.setup() };
}

/** Opens the form and fills in a server that is not saved yet. */
async function fillNewServer(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: "添加服务器" }));
  const dialog = await screen.findByRole("dialog");
  await user.type(within(dialog).getByLabelText("主机"), "gpu.example");
  await user.type(within(dialog).getByLabelText("用户名"), "bob");
  return dialog;
}

it("saves a server only after its test passed", async () => {
  const { host, user } = await renderPage([]);
  host.reports = [reportOf(REFUSED), reportOf(null)];
  const dialog = await fillNewServer(user);
  expect(within(dialog).queryByRole("button", { name: "保存" })).toBeNull();

  await user.click(within(dialog).getByRole("button", { name: "测试连接" }));
  await within(dialog).findByText(/服务器拒绝了连接/);
  expect(within(dialog).getAllByText("没有执行")).toHaveLength(4);

  await user.type(within(dialog).getByLabelText("端口"), "2222");
  await user.click(within(dialog).getByRole("button", { name: "测试连接" }));
  // The hint stands with a passed step; it is no failure.
  await within(dialog).findByText("这台服务器在断线后会终止命令。");
  expect(within(dialog).getAllByText("通过")).toHaveLength(6);
  await user.click(within(dialog).getByRole("button", { name: "保存" }));

  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  // The host is told what is replaced, so it can clean up and knows the server already.
  expect(host.calls).toEqual([
    "test new-1",
    "replace new-1",
    "test new-2",
    "keep new-2",
  ]);
  expect(
    host.connections.map(({ id, name, port }) => ({ id, name, port })),
  ).toEqual([{ id: "new-2", name: "gpu.example", port: 2222 }]);
});

it("marks each step of a running test as soon as it is certain", async () => {
  const { host, queryClient, user } = await renderPage([]);
  askForPassword(host, queryClient);
  const dialog = await fillNewServer(user);
  const passed = () => within(dialog).queryAllByText("通过").length;
  await user.click(within(dialog).getByRole("radio", { name: /^密码/ }));
  await user.click(within(dialog).getByRole("button", { name: "测试连接" }));

  // Asked for the password: the configuration, the host and its fingerprint are behind it.
  const asking = await screen.findByRole("dialog", { name: /登录/ });
  await waitFor(() => expect(passed()).toBe(3));
  await user.type(within(asking).getByLabelText("密码"), "secret");
  expect(passed()).toBe(3);
  await user.click(within(asking).getByRole("button", { name: "继续" }));

  // The rest becomes known at once and still appears one by one.
  await waitFor(() => expect(passed()).toBe(4), { interval: 10 });
  await waitFor(() => expect(passed()).toBe(5), { interval: 10 });
  await within(dialog).findByText(/测试通过/);
  expect(passed()).toBe(6);
});

it("leaves nothing behind when a tested server is not saved", async () => {
  const { host, user } = await renderPage([]);
  const dialog = await fillNewServer(user);
  await user.click(within(dialog).getByRole("button", { name: "测试连接" }));
  await within(dialog).findByRole("button", { name: "保存" });
  // It is no server of the list while it is only being added.
  expect(screen.getByText("还没有添加服务器。")).toBeInTheDocument();
  await user.click(within(dialog).getByRole("button", { name: "取消" }));
  await waitFor(() => expect(host.drafts).toEqual([]));
  expect(host.calls).toEqual(["test new-1", "discard new-1"]);
  expect(host.connections).toEqual([]);
});

it("points to the connection that already exists and still adds another", async () => {
  const { host, user } = await renderPage([
    connectionOf({ host: "gpu.example", user: "bob" }),
  ]);
  const dialog = await fillNewServer(user);
  expect(within(dialog).getByText(/已经添加过.*Build server/)).toBeVisible();

  // After a server was set up anew, adding its address again is the only way back to it.
  await user.click(within(dialog).getByRole("button", { name: "测试连接" }));
  await user.click(await within(dialog).findByRole("button", { name: "保存" }));
  await waitFor(() =>
    expect(host.connections.map(({ id }) => id)).toEqual(["c1", "new-1"]),
  );
});

it("asks for a password without offering to keep it by default", async () => {
  const prompt: RemotePrompt = {
    id: "p1",
    kind: { kind: "password" },
    text: "alice@build.example's password: ",
    canRemember: true,
  };
  const { host, queryClient, user } = await renderPage([
    connectionOf({ state: { kind: "awaitingInput" }, prompt }),
  ]);
  const dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText(/build\.example's password/)).toBeVisible();
  expect(within(dialog).getByRole("checkbox")).not.toBeChecked();
  const field = within(dialog).getByLabelText("密码");
  expect(field).toHaveAttribute("type", "password");
  await user.type(field, "secret");
  await user.click(within(dialog).getByRole("button", { name: "继续" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(host.answers).toEqual([
    {
      connectionId: "c1",
      promptId: "p1",
      answer: { kind: "text", value: "secret", remember: false },
    },
  ]);
  // The answer is gone from memory with its dialog.
  await waitFor(() =>
    expect(queryClient.getMutationCache().getAll()).toEqual([]),
  );
});

const PASSWORD_PROMPT: RemotePrompt = {
  id: "p1",
  kind: { kind: "password" },
  text: "bob@gpu.example's password: ",
  canRemember: true,
};

/** Lets every test of a connection ask for its password and wait for the answer. */
function askForPassword(
  host: ReturnType<typeof createHost>["host"],
  queryClient: QueryClient,
) {
  host.asks = async (id) => {
    const answered = host.answers.length + 1;
    host.drafts = host.drafts.map((draft) => ({
      ...draft,
      prompt: { ...PASSWORD_PROMPT, id: `ask-${id}` },
    }));
    await queryClient.invalidateQueries({
      queryKey: remoteConnectionKeys.list,
    });
    await vi.waitFor(() => expect(host.answers).toHaveLength(answered));
  };
}

it("shows what the chosen login method needs right below it", async () => {
  const { user } = await renderPage([]);
  const dialog = await fillNewServer(user);
  expect(within(dialog).queryByLabelText("私钥文件")).toBeNull();

  await user.click(within(dialog).getByRole("radio", { name: /私钥文件/ }));
  expect(
    within(dialog).getByRole("textbox", { name: "私钥文件" }),
  ).toBeVisible();

  await user.click(within(dialog).getByRole("radio", { name: /^密码/ }));
  expect(
    within(dialog).queryByRole("textbox", { name: "私钥文件" }),
  ).toBeNull();
  const field = within(dialog).getByLabelText("密码", {
    selector: "input[type=password]",
  });
  await user.type(field, "ab{ArrowLeft}c");
  expect(field).toHaveValue("acb");
  expect(within(dialog).getByRole("radio", { name: /^密码/ })).toBeChecked();
});

it("logs in with the password from the form without asking again", async () => {
  const { host, queryClient, user } = await renderPage([]);
  askForPassword(host, queryClient);
  host.reports = [
    reportOf({
      step: "login",
      reason: "passwordRejected",
      detail: null,
      temporary: false,
    }),
    reportOf(null),
  ];
  const dialog = await fillNewServer(user);
  await user.click(within(dialog).getByRole("radio", { name: /^密码/ }));
  const field = within(dialog).getByLabelText("密码", {
    selector: "input[type=password]",
  });
  await user.type(field, "wrong");
  await user.click(within(dialog).getByRole("checkbox"));
  await user.click(within(dialog).getByRole("button", { name: "测试连接" }));
  await within(dialog).findByText(/密码不对/);

  await user.clear(field);
  await user.type(field, "right");
  await user.click(within(dialog).getByRole("button", { name: "测试连接" }));
  await within(dialog).findByRole("button", { name: "保存" });

  expect(screen.getAllByRole("dialog")).toHaveLength(1);
  expect(host.answers.map(({ answer }) => answer)).toEqual([
    { kind: "text", value: "wrong", remember: true },
    { kind: "text", value: "right", remember: true },
  ]);
});

it("asks for the password when the one from the form could not be handed over", async () => {
  const { host, client } = createHost([
    connectionOf({ state: { kind: "awaitingInput" }, prompt: PASSWORD_PROMPT }),
  ]);
  host.losesAnswers = 1;
  const withdraw = offerPassword("c1", { value: "secret", remember: false });
  render(
    <StrictMode>
      <QueryClientProvider client={new QueryClient()}>
        <ContractsClientContext.Provider value={client}>
          <AppI18nProvider>
            <LoginPromptDialog />
          </AppI18nProvider>
        </ContractsClientContext.Provider>
      </QueryClientProvider>
    </StrictMode>,
  );

  expect(await screen.findByRole("dialog", { name: /登录/ })).toBeVisible();
  expect(host.lostAnswers.map(({ answer }) => answer)).toEqual([
    { kind: "text", value: "secret", remember: false },
  ]);
  expect(host.answers).toEqual([]);
  withdraw();
});

it("asks for the password when the form was left without one", async () => {
  const { host, queryClient, user } = await renderPage([]);
  askForPassword(host, queryClient);
  const dialog = await fillNewServer(user);
  await user.click(within(dialog).getByRole("radio", { name: /^密码/ }));
  await user.click(within(dialog).getByRole("button", { name: "测试连接" }));

  const asking = await screen.findByRole("dialog", { name: /登录/ });
  await user.type(within(asking).getByLabelText("密码"), "secret");
  await user.click(within(asking).getByRole("button", { name: "继续" }));
  await screen.findByRole("button", { name: "保存" });
  expect(host.answers.map(({ answer }) => answer)).toEqual([
    { kind: "text", value: "secret", remember: false },
  ]);
});

it("shows the fingerprint and ends the login when it is not confirmed", async () => {
  const { host, user } = await renderPage([
    connectionOf({
      state: { kind: "awaitingInput" },
      prompt: {
        id: "p1",
        kind: {
          kind: "hostKey",
          keyKind: "ED25519",
          fingerprint: "SHA256:abc",
        },
        text: "",
        canRemember: false,
      },
    }),
  ]);
  const dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("SHA256:abc")).toBeVisible();
  expect(within(dialog).queryByRole("checkbox")).toBeNull();
  await user.click(within(dialog).getByRole("button", { name: "取消连接" }));
  await waitFor(() => expect(host.answers).toHaveLength(1));
  expect(host.answers[0]?.answer).toEqual({ kind: "cancel" });
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
});

it("offers the step that fits each state", async () => {
  const { host, user } = await renderPage([
    connectionOf({ id: "a", name: "A", state: { kind: "disconnected" } }),
    connectionOf({
      id: "b",
      name: "B",
      state: {
        kind: "loginRequired",
        failure: {
          step: "login",
          reason: "passwordRejected",
          detail: null,
          temporary: false,
        },
      },
    }),
    connectionOf({
      id: "c",
      name: "C",
      state: { kind: "failed", failure: REFUSED },
    }),
    connectionOf({
      id: "d",
      name: "D",
      state: { kind: "reconnecting", failure: null },
    }),
  ]);
  const row = (name: string) => {
    const found = screen
      .getByRole("heading", { name })
      .closest<HTMLElement>("li");
    if (found === null) throw new Error(`no row ${name}`);
    return within(found);
  };
  expect(row("B").getByText("密码不对，请重新输入。")).toBeVisible();
  expect(row("C").getByText(/这是暂时的/)).toBeVisible();
  await user.click(row("A").getByRole("button", { name: "连接" }));
  await user.click(row("B").getByRole("button", { name: "登录" }));
  await user.click(row("C").getByRole("button", { name: "重试" }));
  await user.click(row("D").getByRole("button", { name: "断开" }));
  await waitFor(() =>
    expect(host.calls).toEqual([
      "connect a",
      "connect b",
      "connect c",
      "disconnect d",
    ]),
  );
});

it("says what comes next according to the state of the connection", async () => {
  const lost = { ...REFUSED, reason: "interrupted" } as const;
  const rejected = {
    ...lost,
    reason: "passwordRejected",
    temporary: false,
  } as const;
  await renderPage([
    connectionOf({
      id: "a",
      name: "A",
      state: { kind: "reconnecting", failure: lost },
    }),
    connectionOf({
      id: "b",
      name: "B",
      state: { kind: "loginRequired", failure: rejected },
    }),
    connectionOf({
      id: "c",
      name: "C",
      state: { kind: "failed", failure: lost },
    }),
  ]);
  const texts = screen
    .getAllByText(/连接中途断开了|密码不对/)
    .map((text) => text.textContent);
  expect(texts).toEqual([
    "连接中途断开了。 Ora 正在自动重连，不用操作。",
    "密码不对，请重新输入。",
    "连接中途断开了。 这是暂时的，可以点“重试”再连一次。",
  ]);
});

const IN_USE: RemoteConnectionDependent[] = [
  { kind: "project", id: "p", name: "App" },
  {
    kind: "session",
    id: "s",
    title: "Fix the build",
    projectId: "p",
    projectName: "App",
  },
];

it("deletes a connection in use after naming what can no longer be used", async () => {
  const { host, user } = await renderPage([connectionOf({})]);
  host.dependents = IN_USE;
  const { dialog, confirm } = await openDeletion(user);
  expect(
    within(dialog).getByText(
      /还有 1 个项目、1 个会话在用这个连接。删除后它们会保留，但不能再对话/,
    ),
  ).toBeVisible();
  // Each session is named under its project.
  const [projects, sessions] = within(dialog).getAllByRole("list");
  expect(within(projects).getByRole("img", { name: "项目" })).toBeVisible();
  expect(within(projects).getByText("App")).toBeVisible();
  expect(within(sessions).getByRole("img", { name: "会话" })).toBeVisible();
  expect(within(sessions).getByText("Fix the build")).toBeVisible();
  // They are kept unless the person says otherwise.
  expect(
    within(dialog).getByRole("checkbox", {
      name: "同时删除这些项目、会话和相关记录",
    }),
  ).not.toBeChecked();

  await user.click(confirm);
  await screen.findByText("还没有添加服务器。");
  expect(host.calls).toEqual(["delete c1 although in use"]);
});

it("deletes everything that goes with a connection when asked", async () => {
  const { host, user } = await renderPage([
    connectionOf({ state: { kind: "connected", server: SERVER } }),
  ]);
  host.dependents = IN_USE;
  const { dialog, confirm } = await openDeletion(user);
  // One choice for the projects, the sessions and what Ora keeps on the server.
  const all = within(dialog).getByRole("checkbox");
  expect(all).not.toBeChecked();
  expect(within(dialog).getByText(/Ora 在服务器上的记录会留在/)).toBeVisible();
  await user.click(all);
  expect(
    within(dialog).getByText("服务器上的项目文件不会删除。"),
  ).toBeVisible();
  await user.click(confirm);
  await screen.findByText("还没有添加服务器。");
  // The connection first, so that a refusal costs nothing; a session before its project.
  expect(host.calls).toEqual([
    "delete c1 and clean although in use",
    "delete session s",
    "delete project p",
  ]);
});

it("leaves the server alone with the projects and sessions of a connection", async () => {
  const { host, user } = await renderPage([
    connectionOf({ state: { kind: "connected", server: SERVER } }),
  ]);
  host.dependents = IN_USE;
  const { confirm } = await openDeletion(user);
  await user.click(confirm);
  await screen.findByText("还没有添加服务器。");
  expect(host.calls).toEqual(["delete c1 although in use"]);
});

it("deletes the projects and sessions of a server that cannot be reached", async () => {
  const { host, user } = await renderPage([connectionOf({})]);
  host.dependents = IN_USE;
  const { dialog, confirm } = await openDeletion(user);
  await user.click(within(dialog).getByRole("checkbox"));
  expect(within(dialog).getByText(/现在没有连接/)).toBeVisible();
  await user.click(confirm);
  await screen.findByText("还没有添加服务器。");
  expect(host.calls).toEqual([
    "delete c1 although in use",
    "delete session s",
    "delete project p",
  ]);
});

it("offers nothing to delete along while nothing uses a connection", async () => {
  const { user } = await renderPage([connectionOf({})]);
  const { dialog } = await openDeletion(user);
  expect(within(dialog).queryByRole("checkbox")).toBeNull();
});

/** Opens the dialog that deletes the only connection. */
async function openDeletion(user: ReturnType<typeof userEvent.setup>) {
  await user.click(await screen.findByRole("button", { name: /更多操作/ }));
  await user.click(await screen.findByRole("menuitem", { name: "删除连接" }));
  const dialog = await screen.findByRole("alertdialog");
  const confirm = within(dialog).getByRole("button", { name: "删除连接" });
  await waitFor(() => expect(confirm).toBeEnabled());
  return { dialog, confirm };
}

it("deletes nothing while the server could not be cleaned, unless told to leave it", async () => {
  const { host, user } = await renderPage([
    connectionOf({ state: { kind: "connected", server: SERVER } }),
  ]);
  const unreadable = serverCommand({
    id: "operation-2",
    subject: { kind: "command", command: "", directory: "/", background: true },
  });
  host.running = { operations: [serverCommand(), unreadable], isCertain: true };
  host.problems = [
    { kind: "stillRunning", commands: ["make test"], unreadable: 1 },
  ];
  const { dialog, confirm } = await openDeletion(user);
  expect(within(dialog).getByText(/删除会直接终止它们/)).toBeVisible();
  // A command whose record cannot be read is still named as something that ends.
  expect(within(dialog).getByText("命令内容不可读")).toBeVisible();

  await user.click(confirm);
  expect(await within(dialog).findByRole("alert")).toHaveTextContent(
    /没有删除：不能确认这些命令已经停止.*make test.*另有 1 条操作的记录已损坏/,
  );
  await user.click(within(dialog).getByRole("checkbox"));
  expect(within(dialog).queryByRole("alert")).toBeNull();
  await user.click(confirm);
  await screen.findByText("还没有添加服务器。");
  expect(host.calls).toEqual(["delete c1 and clean", "delete c1"]);
});

it("says what is unknown when a server without a connection is deleted", async () => {
  const { host, user } = await renderPage([connectionOf({})]);
  host.running = { operations: [serverCommand()], isCertain: false };
  const { dialog } = await openDeletion(user);
  expect(
    within(dialog).getByText(/无法确认这些命令是否仍在运行/),
  ).toBeVisible();
  expect(within(dialog).getByText(/现在没有连接/)).toBeVisible();
  expect(within(dialog).queryByRole("checkbox")).toBeNull();
});

it("keeps the address dialog open when another machine answered", async () => {
  const { host, user } = await renderPage([connectionOf({})]);
  await user.click(screen.getByRole("button", { name: /更多操作/ }));
  await user.click(await screen.findByRole("menuitem", { name: "修改地址" }));
  const dialog = await screen.findByRole("dialog");
  const submit = within(dialog).getByRole("button", { name: "核对并保存" });
  expect(submit).toBeDisabled();
  const field = within(dialog).getByLabelText("主机");
  await user.clear(field);
  await user.type(field, "other.example");
  await user.click(submit);
  await within(dialog).findByText("没有修改，仍使用原来的地址。");
  expect(within(dialog).getByText(/服务器的指纹变了/)).toBeVisible();
  expect(host.calls).toEqual(["address c1 other.example"]);
});

it("tells when the credential of the previous login was not removed", async () => {
  const warning = vi.spyOn(toast, "warning").mockImplementation(() => "id");
  const { host, user } = await renderPage([
    connectionOf({ credentialSaved: true }),
  ]);
  const changeLogin = async () => {
    await user.click(screen.getByRole("button", { name: /更多操作/ }));
    await user.click(
      await screen.findByRole("menuitem", { name: "修改登录方式" }),
    );
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("radio", { name: /自动选择/ }));
    await user.click(
      within(dialog).getByRole("button", { name: "保存并重新连接" }),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  };
  await changeLogin();
  expect(warning).not.toHaveBeenCalled();
  host.removesCredentials = false;
  await changeLogin();
  expect(warning).toHaveBeenCalledExactlyOnceWith(
    expect.stringContaining("没有删掉原来的密码"),
  );
  expect(host.calls).toEqual([
    "login c1 automaticKey",
    "login c1 automaticKey",
  ]);
  warning.mockRestore();
});

it("tells in the details that commands may end with the connection", async () => {
  const { user } = await renderPage([
    connectionOf({
      state: {
        kind: "connected",
        server: { ...SERVER, logoutCleanup: "unknown", loginOutput: "Welcome" },
      },
    }),
  ]);
  await user.click(screen.getByRole("button", { name: "详情" }));
  expect(screen.getByText("无法确认断线后命令是否继续运行。")).toBeVisible();
  expect(screen.getByText("/home/alice/.ora-remote")).toBeVisible();
  expect(screen.getByText("Welcome")).toBeVisible();
  await screen.findByText("没有");
});

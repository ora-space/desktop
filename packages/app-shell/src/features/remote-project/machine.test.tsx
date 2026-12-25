import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { TooltipProvider } from "@ora/ui";
import { createChatStore } from "@ora/chat";
import { StrictMode, type ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import "../../i18n/i18n-instance";
import { useUiStore } from "../../state/stores/ui-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import {
  addServerProject,
  createRemoteProjectMemory,
  remoteProjectHandlers,
  serverConnection,
} from "../../test/memory/remote-projects";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "../../test/memory/workspaces";
import { MachineBadge } from "./machine-badge";
import { MachineMenu } from "./machine-menu";
import { ServerStatus } from "./server-status";

vi.mock("../remote-connection/availability", () => ({
  SSH_CONNECTIONS_AVAILABLE: true,
}));

/** One project here and one on a server. */
function createState() {
  const state = {
    ...createWorkspaceMemory(),
    remote: createRemoteProjectMemory(),
  };
  state.projects.push({ id: "here", name: "notes" });
  addServerProject(state, "there", "/data/app");
  return state;
}

function renderWith(
  state: ReturnType<typeof createState>,
  node: ReactNode,
  overrides: TestHandlers = {},
) {
  const client = createTestClient({
    ...workspaceHandlers(state),
    ...remoteProjectHandlers(state),
    ...overrides,
  });
  const Wrapper = createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );
  render(
    <Wrapper>
      <TooltipProvider>{node}</TooltipProvider>
    </Wrapper>,
  );
  return userEvent.setup();
}

/** Opens the server's submenu by keyboard; the pointer path depends on real layout. */
async function openServer(user: ReturnType<typeof userEvent.setup>) {
  const server = await screen.findByRole("menuitem", { name: /server-b/ });
  act(() => server.focus());
  await user.keyboard("{ArrowRight}");
}

beforeEach(() => {
  useUiStore.getState().setDialog(null);
  useWorkspaceSelectionStore.getState().clearSelection();
});

describe("MachineBadge", () => {
  it("names the server even while it is disconnected, and offers to connect first", async () => {
    const state = createState();
    state.remote.connections = [
      serverConnection({ state: { kind: "disconnected" } }),
    ];
    const user = renderWith(
      state,
      <MachineBadge workspaceId="workspace-there" />,
    );

    const badge = await screen.findByRole("button", {
      name: "server-b 的连接操作",
    });
    expect(badge).toHaveTextContent("server-b");
    expect(badge).toHaveTextContent("未连接");
    await user.click(badge);
    const items = await screen.findAllByRole("menuitem");
    expect(items.map((item) => item.textContent)).toEqual([
      "连接",
      "测试连接",
      "改名",
    ]);
    await user.click(items[0]!);

    await waitFor(() => expect(state.remote.calls).toEqual(["connect c1"]));
    await waitFor(() => expect(badge).toHaveTextContent("已连接"));
  });

  it("renames the server everywhere it is shown", async () => {
    const state = createState();
    useWorkspaceSelectionStore.getState().selectProject("there");
    const user = renderWith(
      state,
      <>
        <MachineBadge workspaceId="workspace-there" />
        <MachineMenu className="" />
      </>,
    );

    await user.click(
      await screen.findByRole("button", { name: "server-b 的连接操作" }),
    );
    await user.click(await screen.findByRole("menuitem", { name: "改名" }));
    const name = await screen.findByRole("textbox");
    await user.clear(name);
    await user.type(name, "build{Enter}");

    expect(
      await screen.findByRole("button", { name: "build 的连接操作" }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "选择项目所在的机器" }),
      ).toHaveTextContent("build"),
    );
  });

  it("tests the connection step by step and shows the result, also in Strict Mode", async () => {
    let finish = () => {};
    const user = renderWith(
      createState(),
      <StrictMode>
        <MachineBadge workspaceId="workspace-there" />
      </StrictMode>,
      {
        testRemoteConnection: () =>
          new Promise((resolve) => {
            finish = () =>
              resolve({
                steps: (
                  [
                    "checkConfig",
                    "reach",
                    "hostKey",
                    "login",
                    "checkSystem",
                    "prepareHelper",
                  ] as const
                ).map((step) => ({ step, outcome: "passed" as const })),
                failure: null,
                server: null,
              });
          }),
      },
    );
    await user.click(
      await screen.findByRole("button", { name: "server-b 的连接操作" }),
    );
    await user.click(await screen.findByRole("menuitem", { name: "测试连接" }));

    const dialog = await screen.findByRole("dialog", { name: "测试连接" });
    expect(dialog).toHaveTextContent("server-b · ");
    expect(dialog).toHaveTextContent("准备服务器上的程序");
    expect(dialog).toHaveTextContent("测试中…");
    const passed = () => within(dialog).queryAllByText("通过").length;
    expect(passed()).toBe(0);

    finish();
    expect(await screen.findByText(/测试通过/)).toBeVisible();
    // The steps stay where they were and are all marked.
    expect(passed()).toBe(6);
    expect(dialog).toHaveTextContent("准备服务器上的程序");
    expect(dialog).not.toHaveTextContent("测试中…");
  });

  it("labels a local project only once a server was added", async () => {
    const state = createState();
    renderWith(state, <MachineBadge workspaceId="workspace-here" />);
    expect(await screen.findByText("本机")).toBeInTheDocument();
  });

  it("shows nothing for a local project while there is no server", async () => {
    const state = createState();
    state.remote.connections = [];
    renderWith(state, <MachineBadge workspaceId="workspace-here" />);
    await act(async () => {});
    expect(screen.queryByText("本机")).toBeNull();
  });
});

describe("MachineMenu", () => {
  it("starts in a project of the chosen server", async () => {
    const state = createState();
    useWorkspaceSelectionStore.getState().selectProject("here");
    const user = renderWith(state, <MachineMenu className="" />);

    await user.click(
      screen.getByRole("button", { name: "选择项目所在的机器" }),
    );
    await openServer(user);
    await user.click(await screen.findByRole("menuitem", { name: /app/ }));

    expect(useWorkspaceSelectionStore.getState().selection.projectId).toBe(
      "there",
    );
  });

  it("tells whether the server is connected, and nothing of the kind for this computer", async () => {
    const state = createState();
    state.remote.connections = [
      serverConnection({ state: { kind: "disconnected" } }),
    ];
    useWorkspaceSelectionStore.getState().selectProject("there");
    const user = renderWith(
      state,
      <>
        <MachineBadge workspaceId="workspace-there" />
        <MachineMenu className="" />
      </>,
    );
    const menu = screen.getByRole("button", { name: "选择项目所在的机器" });
    const dot = () => menu.querySelector("[data-connected]");
    await waitFor(() =>
      expect(dot()).toHaveAttribute("data-connected", "false"),
    );
    expect(menu).toHaveAccessibleDescription(/^未连接/);

    await user.click(
      await screen.findByRole("button", { name: "server-b 的连接操作" }),
    );
    await user.click(await screen.findByRole("menuitem", { name: "连接" }));
    await waitFor(() =>
      expect(dot()).toHaveAttribute("data-connected", "true"),
    );
    expect(menu).toHaveAccessibleDescription(/^已连接/);

    act(() => useWorkspaceSelectionStore.getState().selectProject("here"));
    expect(dot()).toBeNull();
  });

  it("leads to another directory of the server", async () => {
    const user = renderWith(createState(), <MachineMenu className="" />);

    await user.click(
      screen.getByRole("button", { name: "选择项目所在的机器" }),
    );
    await openServer(user);
    await user.click(
      await screen.findByRole("menuitem", { name: "打开其他目录…" }),
    );

    expect(useUiStore.getState().dialog).toEqual({
      kind: "remoteProject",
      from: "directory",
      connectionId: "c1",
    });
  });
});

describe("ServerStatus", () => {
  it("offers a login when one is needed", async () => {
    const state = createState();
    const user = renderWith(
      state,
      <ServerStatus
        connection={serverConnection({
          state: { kind: "loginRequired", failure: null },
        })}
      />,
    );

    expect(screen.getByText("server-b 需要登录")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "登录" }));
    await waitFor(() => expect(state.remote.calls).toEqual(["connect c1"]));
  });

  it("explains why it stopped reconnecting and lets the person try again", async () => {
    const state = createState();
    const user = renderWith(
      state,
      <ServerStatus
        connection={serverConnection({
          state: {
            kind: "failed",
            failure: {
              step: "login",
              reason: "passwordUnjudged",
              detail: null,
              temporary: false,
            },
          },
        })}
      />,
    );

    expect(
      screen.getByText(/为了不让账号被锁，Ora 停止了自动重连/),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "重试" }));
    await waitFor(() => expect(state.remote.calls).toEqual(["connect c1"]));
  });

  it("offers no way around a changed fingerprint", () => {
    renderWith(
      createState(),
      <ServerStatus
        connection={serverConnection({
          state: {
            kind: "failed",
            failure: {
              step: "hostKey",
              reason: "hostKeyChanged",
              detail: null,
              temporary: false,
            },
          },
        })}
      />,
    );

    expect(screen.getByText("连不上 server-b")).toBeInTheDocument();
    expect(screen.queryByRole("button")).toBeNull();
  });
});

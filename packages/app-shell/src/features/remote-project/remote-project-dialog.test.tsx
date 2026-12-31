import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { TooltipProvider } from "@ora/ui";
import { createChatStore } from "@ora/chat";
import { beforeEach, describe, expect, it, vi } from "vitest";
import "../../i18n/i18n-instance";
import { remoteConnectionKeys } from "../../state/data/remote-connections";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import type { DialogState } from "../../state/stores/ui-store";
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
  hostError,
  remoteProjectHandlers,
  serverConnection,
} from "../../test/memory/remote-projects";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "../../test/memory/workspaces";
import { RemoteProjectDialog } from "./remote-project-dialog";

vi.mock("../remote-connection/availability", () => ({
  SSH_CONNECTIONS_AVAILABLE: true,
}));

type RemoteDialog = Extract<DialogState, { kind: "remoteProject" }>;

const DIRECTORY: RemoteDialog = {
  kind: "remoteProject",
  from: "directory",
  connectionId: "c1",
};

/** One server with two projects' worth of directories and nothing created yet. */
function createState() {
  const state = {
    ...createWorkspaceMemory(),
    remote: createRemoteProjectMemory(),
  };
  state.remote.directories = {
    "/data": [
      { name: "app", accessible: true },
      { name: "private", accessible: false },
    ],
    "/data/app": [],
    "/home/alice": [{ name: "code", accessible: true }],
  };
  return state;
}

/** Opens the flow against `state`; `overrides` replaces single host operations. */
function openDialog(
  state: ReturnType<typeof createState>,
  dialog: RemoteDialog = DIRECTORY,
  overrides: TestHandlers = {},
) {
  const client = createTestClient({
    ...workspaceHandlers(state),
    ...remoteProjectHandlers(state),
    ...overrides,
  });
  const queryClient = createTestQueryClient();
  const Wrapper = createHookWrapper(
    client,
    queryClient,
    createChatStore(client.session),
  );
  const onClose = vi.fn();
  render(
    <Wrapper>
      <TooltipProvider>
        <RemoteProjectDialog dialog={dialog} onClose={onClose} />
      </TooltipProvider>
    </Wrapper>,
  );
  return { onClose, queryClient, user: userEvent.setup() };
}

const field = () => screen.findByRole("combobox", { name: "项目目录" });

beforeEach(() => {
  useWorkspaceSelectionStore.getState().clearSelection();
});

describe("the note on where the agent runs", () => {
  const text = /Agent 在你的电脑上运行，通过 SSH/;
  const note = () => screen.findByRole("button", { name: "Agent 在哪里运行" });

  it("stays behind an icon while a server is added, which starts at the host", async () => {
    const { user } = openDialog(createState(), {
      kind: "remoteProject",
      from: "addServer",
    });
    const icon = await note();
    await waitFor(() =>
      expect(screen.getByRole("textbox", { name: "主机" })).toHaveFocus(),
    );
    expect(screen.queryByText(text)).toBeNull();

    await user.hover(icon);
    expect(await screen.findByText(text)).toBeVisible();
  });

  it("stays behind an icon while a server is chosen, which starts at the first one", async () => {
    const { user } = openDialog(createState(), {
      kind: "remoteProject",
      from: "chooseServer",
    });
    const icon = await note();
    await waitFor(() =>
      expect(screen.getByRole("button", { name: /server-b/ })).toHaveFocus(),
    );
    expect(screen.queryByText(text)).toBeNull();

    await user.hover(icon);
    expect(await screen.findByText(text)).toBeVisible();
  });
});

describe("choosing a directory", () => {
  it("suggests directories used before, then the ones found, without repeating any", async () => {
    const state = createState();
    addServerProject(state, "p1", "/data/app");
    state.remote.found = {
      paths: ["/data/app", "/srv/site"],
      incomplete: true,
    };
    openDialog(state);

    await screen.findByText("site", {}, { timeout: 5_000 });
    expect(
      screen.getAllByRole("option").map((option) => option.textContent),
    ).toEqual(["app", "site"]);
    expect(screen.getByText(/可能没有列全/)).toBeInTheDocument();
  });

  it("shows the full path of the row under the mouse or reached with the keys", async () => {
    const state = createState();
    state.remote.found = {
      paths: ["/srv/site", "/srv/wiki"],
      incomplete: false,
    };
    const { user } = openDialog(state);
    const site = await screen.findByRole("option", { name: /site/ });
    expect(screen.queryByText("/srv/site")).toBeNull();

    await user.hover(site);
    expect(await screen.findByRole("tooltip")).toHaveTextContent("/srv/site");
    // Only one at a time, also when the mouse rests on a row while the keys move on.
    await user.keyboard("{ArrowDown}{ArrowDown}");
    await waitFor(() =>
      expect(
        screen.getAllByRole("tooltip").map((tooltip) => tooltip.textContent),
      ).toEqual(["/srv/wiki"]),
    );
    await user.keyboard("w");
    await waitFor(() => expect(screen.queryByRole("tooltip")).toBeNull());
  });

  it("names the directory above where two projects have the same name", async () => {
    const state = createState();
    state.remote.found = {
      paths: ["/srv/blue/app", "/srv/green/app", "/srv/site"],
      incomplete: false,
    };
    openDialog(state);

    await screen.findByText("site");
    expect(
      screen.getAllByRole("option").map((option) => option.textContent),
    ).toEqual(["appblue", "appgreen", "site"]);
  });

  it("completes a path level by level with Tab and creates the project there", async () => {
    const state = createState();
    const { user, onClose } = openDialog(state);

    await user.type(await field(), "/data/a");
    await screen.findByRole("option", { name: "app" });
    await user.tab();
    expect(await field()).toHaveValue("/data/app/");
    await user.click(screen.getByRole("button", { name: "使用这个目录" }));

    await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
    expect(state.remote.created).toEqual([
      { name: "app", connectionId: "c1", path: "/data/app" },
    ]);
    expect(useWorkspaceSelectionStore.getState().selection.projectId).toBe(
      "remote-1",
    );
  });

  it("uses the home directory itself once it is typed", async () => {
    const state = createState();
    const { user } = openDialog(state);
    const use = await screen.findByRole("button", { name: "使用这个目录" });
    expect(use).toBeDisabled();

    await user.type(await field(), "~");
    await screen.findByRole("option", { name: "code" });
    await user.click(use);

    await waitFor(() =>
      expect(state.remote.created).toEqual([
        { name: "alice", connectionId: "c1", path: "~" },
      ]),
    );
  });

  it("marks a directory without permission and does not go into it", async () => {
    const { user } = openDialog(createState());

    await user.type(await field(), "/data/p");
    const option = await screen.findByRole("option", { name: /private/ });
    expect(option).toHaveAttribute("aria-disabled", "true");
    expect(option).toHaveTextContent("没有权限");
    await user.click(option);

    expect(await field()).toHaveValue("/data/p");
  });

  it("browses from the home directory and back up", async () => {
    const { user } = openDialog(createState());

    await user.click(
      await screen.findByRole("button", { name: "从主目录浏览" }),
    );
    expect(
      await screen.findByRole("option", { name: "code" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "上一级" }));

    expect(await field()).toHaveValue("/home/");
  });

  it("keeps what was typed when the host refuses the directory", async () => {
    const { user, onClose } = openDialog(createState(), DIRECTORY, {
      createRemoteProject: async () => {
        throw hostError("file_system_path_not_found");
      },
    });

    await user.type(await field(), "/data/gone");
    await user.click(screen.getByRole("button", { name: "使用这个目录" }));

    expect(await screen.findByText(/所选路径不存在/)).toBeInTheDocument();
    expect(await field()).toHaveValue("/data/gone");
    expect(onClose).not.toHaveBeenCalled();
    expect(
      useWorkspaceSelectionStore.getState().selection.projectId,
    ).toBeNull();
  });

  it("keeps what was typed when the server is lost, and says why it cannot go on", async () => {
    const state = createState();
    const { user, queryClient } = openDialog(state);
    await user.type(await field(), "/data/app");
    await screen.findByRole("option", { name: "app" });

    state.remote.connections = [
      serverConnection({
        state: {
          kind: "failed",
          failure: {
            step: "reach",
            reason: "connectionRefused",
            detail: null,
            temporary: true,
          },
        },
      }),
    ];
    await act(() =>
      queryClient.invalidateQueries({ queryKey: remoteConnectionKeys.all }),
    );

    expect(await screen.findByText("连不上 server-b")).toBeInTheDocument();
    expect(await field()).toHaveValue("/data/app");
    expect(screen.getByRole("button", { name: "使用这个目录" })).toBeDisabled();
  });
});

describe("choosing the server", () => {
  it("lists the added servers and connects the chosen one", async () => {
    const state = createState();
    state.remote.connections = [
      serverConnection({ state: { kind: "disconnected" } }),
    ];
    const { user } = openDialog(state, {
      kind: "remoteProject",
      from: "chooseServer",
    });

    await user.click(await screen.findByRole("button", { name: /server-b/ }));

    expect(await field()).toBeInTheDocument();
    await waitFor(() => expect(state.remote.calls).toContain("connect c1"));
  });

  it("starts with adding one while there is none", async () => {
    const state = createState();
    state.remote.connections = [];
    openDialog(state, { kind: "remoteProject", from: "chooseServer" });

    expect(
      await screen.findByRole("heading", { name: /添加服务器/ }),
    ).toBeInTheDocument();
  });

  /** Adds a server in the flow and stops at its directory step, before any project exists. */
  async function addServerOnTheWay() {
    const state = createState();
    state.remote.connections = [];
    const added = serverConnection({ id: "new" });
    const opened = openDialog(
      state,
      { kind: "remoteProject", from: "addServer" },
      {
        draftRemoteConnection: async () => added,
        keepRemoteConnectionDraft: async () => {
          state.remote.connections = [added];
          return added;
        },
        testRemoteConnection: async () => ({
          steps: [],
          failure: null,
          server: null,
        }),
      },
    );
    const { user } = opened;
    await user.type(await screen.findByLabelText("主机"), "b.example");
    await user.type(screen.getByLabelText("用户名"), "alice");
    await user.click(screen.getByRole("button", { name: "测试连接" }));
    await user.click(
      await screen.findByRole("button", { name: "下一步：选择目录" }),
    );
    await field();
    return { ...opened, state, added };
  }

  it("says that cancelling removes the server just added, and does so", async () => {
    const { state, user, onClose } = await addServerOnTheWay();

    expect(
      screen.getByText(/“取消”会同时删除刚添加的服务器 server-b/),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "取消" }));

    await waitFor(() => expect(state.remote.connections).toEqual([]));
    expect(state.remote.calls).toContain("delete new and clean");
    expect(onClose).toHaveBeenCalledOnce();
    expect(state.projects).toEqual([]);
  });

  it.each([
    ["Escape", (user: UserEvent) => user.keyboard("{Escape}")],
    [
      "the close button",
      (user: UserEvent) =>
        user.click(screen.getByRole("button", { name: "Close" })),
    ],
    [
      "a press outside",
      (user: UserEvent) =>
        user.click(document.querySelector('[data-slot="dialog-overlay"]')!),
    ],
  ])("keeps the server just added when closed with %s", async (_, dismiss) => {
    const { state, user, onClose, added } = await addServerOnTheWay();

    await dismiss(user);

    await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
    // A removal would be requested by now: it is sent before the dialog closes.
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(state.remote.connections).toEqual([added]);
    expect(state.remote.calls).not.toContain("delete new");
  });

  it("does not mention removal for a server that was there before", async () => {
    const state = createState();
    const { user, onClose } = openDialog(state);
    await field();

    expect(screen.queryByText(/会同时删除/)).toBeNull();
    await user.click(screen.getByRole("button", { name: "取消" }));

    await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
    expect(state.remote.connections).toHaveLength(1);
  });
});

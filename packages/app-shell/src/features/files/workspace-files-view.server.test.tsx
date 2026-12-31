import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createChatStore } from "@ora/chat";
import type { ListWorkspaceDirectoryResponse } from "@ora/contracts";
import { describe, expect, it, vi } from "vitest";
import "../../i18n/i18n-instance";
import { PlatformProvider } from "../../platform";
import { remoteConnectionKeys } from "../../state/data/remote-connections";
import { fileKeys } from "../../state/data/files";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { emptyFilesHandlers } from "../../test/memory/files";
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
import { createStubPlatform } from "../../test/stub-platform";
import { WorkspaceFilesView } from "./workspace-files-view";

const LISTING: ListWorkspaceDirectoryResponse = {
  path: "",
  entries: [
    { name: "src", path: "src", kind: "directory", isSymbolicLink: false },
    { name: "main.rs", path: "main.rs", kind: "file", isSymbolicLink: false },
    {
      name: "secret",
      path: "secret",
      kind: "directory",
      isSymbolicLink: false,
      problem: "noPermission",
    },
    {
      name: "away",
      path: "away",
      kind: "directory",
      isSymbolicLink: true,
      problem: "outsideProject",
    },
  ],
  omitted: 12,
};

/** Shows the files of a project at `/data/app` on a connected server. */
function renderServerFiles(
  overrides: TestHandlers = {},
  surface: "explorer" | "search" = "explorer",
) {
  const state = {
    ...createWorkspaceMemory(),
    remote: createRemoteProjectMemory(),
  };
  addServerProject(state, "p1", "/data/app");
  const watchProject = vi.fn(emptyFilesHandlers().watchProject);
  const listProjectDirectory = vi.fn(async () => LISTING);
  const handlers: TestHandlers = {
    ...workspaceHandlers(state),
    ...remoteProjectHandlers(state),
    ...emptyFilesHandlers(),
    watchProject,
    listProjectDirectory,
    readProjectFile: async ({ path }) => ({
      path,
      content: "fn main() {}\n",
      version: "1",
      sizeBytes: 13,
    }),
    ...overrides,
  };
  const client = createTestClient(handlers);
  const queryClient = createTestQueryClient();
  const Wrapper = createHookWrapper(
    client,
    queryClient,
    createChatStore(client.session),
  );
  render(
    <Wrapper>
      <PlatformProvider adapter={createStubPlatform()}>
        <WorkspaceFilesView
          projectId="p1"
          taskId={undefined}
          hideHeader
          surface={surface}
        />
      </PlatformProvider>
    </Wrapper>,
  );
  /** Loses the server: reads fail from now on and the connection says so. */
  const disconnect = async () => {
    handlers.listProjectDirectory = async () => {
      throw hostError("remote_connection_unavailable");
    };
    state.remote.connections = [
      serverConnection({ state: { kind: "disconnected" } }),
    ];
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: fileKeys.projectFiles("p1"),
      });
      await queryClient.invalidateQueries({
        queryKey: remoteConnectionKeys.all,
      });
    });
  };
  return { state, disconnect, watchProject, user: userEvent.setup() };
}

describe("WorkspaceFilesView for a project on a server", () => {
  it("names the server and directory, and watches nothing on this computer", async () => {
    const { watchProject } = renderServerFiles();

    expect(await screen.findByText("server-b")).toBeInTheDocument();
    expect(screen.getByText("/data/app")).toBeInTheDocument();
    await screen.findByText("main.rs");
    expect(watchProject).not.toHaveBeenCalled();
  });

  it("marks what cannot be opened and says that more was left out", async () => {
    const { user } = renderServerFiles();

    const secret = await screen.findByText("secret");
    expect(screen.getByText("没有权限")).toBeInTheDocument();
    expect(screen.getByText("在项目目录之外")).toBeInTheDocument();
    expect(screen.getByText("还有 12 项没有显示")).toBeInTheDocument();
    await user.click(secret);
    expect(secret.closest("[aria-disabled]")).toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });

  it("offers copying paths and nothing that writes or opens a file here", async () => {
    renderServerFiles();

    fireEvent.contextMenu(await screen.findByText("main.rs"));

    const items = await screen.findAllByRole("menuitem");
    // Referring to a file in the chat only names it; nothing is read or opened here.
    expect(items.map((item) => item.textContent)).toEqual([
      "引用到对话",
      "复制路径",
      "复制相对路径",
    ]);
  });

  it("says that a search may have missed something when a directory could not be read", async () => {
    renderServerFiles(
      {
        searchProject: async () => ({
          results: [{ kind: "file", path: "src/price.rs" }],
          truncated: true,
        }),
      },
      "search",
    );

    await screen.findByText("server-b");
    fireEvent.change(screen.getByPlaceholderText("搜索文件或内容"), {
      target: { value: "price" },
    });

    expect(await screen.findByText(/可能没有找全/)).toBeInTheDocument();
    expect(screen.queryByText(/仅显示前 500 条/)).toBeNull();
  });

  it("keeps what it loaded when the server is lost, marked as possibly out of date", async () => {
    const { disconnect } = renderServerFiles();
    await screen.findByText("main.rs");

    await disconnect();

    expect(
      await screen.findByText("已断开，内容可能不是最新"),
    ).toBeInTheDocument();
    expect(screen.getByText("main.rs")).toBeInTheDocument();
  });

  it.each([
    ["file_system_file_too_large", "文件超过 10 MB，不能在这里打开。"],
    [
      "file_system_file_not_text",
      "这是二进制文件，或者不是 UTF-8 文本，不能在这里打开。",
    ],
    ["remote_connection_unavailable", "服务器没有连接，请先连接服务器。"],
  ] as const)("explains %s", async (code, message) => {
    const { user } = renderServerFiles({
      readProjectFile: async () => {
        throw hostError(code);
      },
    });

    await user.click(await screen.findByText("main.rs"));

    await waitFor(() =>
      expect(screen.getAllByText(message)).not.toHaveLength(0),
    );
  });
});

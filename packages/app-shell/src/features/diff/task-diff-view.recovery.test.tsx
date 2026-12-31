import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  RemoteContractError,
  type GetWorkspaceDiffResponse,
} from "@ora/contracts";
import type { ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";
import { ContractsClientContext } from "../../contracts-client-context";
import { AppI18nProvider } from "../../i18n/i18n";
import "../../i18n/i18n-instance";
import { PlatformProvider } from "../../platform";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { createSurfaceTestPlatform } from "../../test/surface-test-platform";
import { diffKeys } from "../../state/data/diff";
import { WorkspaceReviewLayout } from "../workspace/workspace-review-layout";

vi.mock("../files/workspace-review-files-panel", () => ({
  WorkspaceReviewFilesPanel: ({ toolbar }: { toolbar?: ReactNode }) => (
    <section aria-label="Files panel">{toolbar}</section>
  ),
}));

function mountReview(
  workspaceId: string,
  getWorkspaceDiff: NonNullable<TestHandlers["getWorkspaceDiff"]>,
  retry = false as false | number,
) {
  const projectId = `project-${workspaceId}`;
  const client = createTestClient({
    getWorkspaceDiff,
    getWorkspaceStatus: async () => ({ entries: [] }),
    listWorkspaces: async () => ({
      workspaces: [
        {
          id: workspaceId,
          projectId,
          kind: "main",
          lifecycle: "active",
          directory: { kind: "present", git: "repository" },
        },
      ],
    }),
  });
  const queries = new QueryClient({
    defaultOptions: { queries: { retry, retryDelay: 0 } },
  });
  const host = createSurfaceTestPlatform({ embedded: false });
  render(
    <QueryClientProvider client={queries}>
      <ContractsClientContext.Provider value={client}>
        <AppI18nProvider>
          <PlatformProvider adapter={host.platform}>
            <WorkspaceReviewLayout
              context={{ kind: "project", projectId, workspaceId }}
            >
              <div>conversation</div>
            </WorkspaceReviewLayout>
          </PlatformProvider>
        </AppI18nProvider>
      </ContractsClientContext.Provider>
    </QueryClientProvider>,
  );
  return queries;
}

const tooLarge = () =>
  new RemoteContractError(
    {
      code: "workspace_diff_too_large",
      params: {},
      requestId: "550e8400-e29b-41d4-a716-446655440000",
    },
    null,
  );

const patch = {
  kind: "patch" as const,
  contextLimited: false,
  baseCommitId: null,
  headCommitId: "head",
  patch:
    "diff --git a/small.txt b/small.txt\nnew file mode 100644\n--- /dev/null\n+++ b/small.txt\n@@ -0,0 +1 @@\n+small change\n",
};

describe("Git diff recovery in the workspace review panel", () => {
  it("lets the user switch to Files from an expanded diff error and retry Changes", async () => {
    let fail = true;
    mountReview("failed", async () => {
      if (fail) throw new Error("test transport failure");
      return patch;
    });
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "变更" }));
    await screen.findByText("无法加载变更");

    await user.click(screen.getByRole("button", { name: "宽屏展开变更面板" }));
    const expanded = screen.getByRole("region", { name: "宽屏变更面板" });
    expect(expanded).toContainElement(await screen.findByText("无法加载变更"));
    await user.click(screen.getByRole("button", { name: "文件" }));
    expect(
      screen.getByRole("region", { name: "Files panel" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "变更" }));
    await screen.findByText("无法加载变更");
    fail = false;
    await user.click(screen.getByRole("button", { name: "重试" }));
    expect(await screen.findByText("small change")).toBeInTheDocument();
  });

  it("renders a compact aggregate in the normal Changes view", async () => {
    const getWorkspaceDiff = vi.fn(async () => ({
      ...patch,
      contextLimited: true,
    }));
    mountReview("compact", getWorkspaceDiff);
    await userEvent.setup().click(screen.getByRole("button", { name: "变更" }));
    expect(await screen.findByText("small change")).toBeInTheDocument();
    expect(screen.getByText("仅显示变更附近的上下文。")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "返回变更视图" })).toBeNull();
    expect(getWorkspaceDiff).toHaveBeenCalledTimes(1);
  });

  it("lists oversized changes and isolates a file that exceeds the preview limit", async () => {
    const getWorkspaceDiff = vi.fn<
      NonNullable<TestHandlers["getWorkspaceDiff"]>
    >(async ({ selection }) => {
      if (selection.kind === "patch") throw tooLarge();
      if (selection.kind === "files") {
        return {
          baseCommitId: patch.baseCommitId,
          headCommitId: patch.headCommitId,
          kind: "files",
          files: [
            { path: "huge.txt", oldPath: null, status: "modified" },
            { path: "deleted.txt", oldPath: null, status: "deleted" },
            { path: "small.txt", oldPath: null, status: "added" },
          ],
        };
      }
      if (selection.path === "huge.txt" || selection.path === "deleted.txt")
        throw tooLarge();
      return {
        kind: "file",
        baseCommitId: patch.baseCommitId,
        headCommitId: patch.headCommitId,
        patch: patch.patch,
      };
    });
    mountReview("large", getWorkspaceDiff, 1);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "变更" }));
    const viewByFile = await screen.findByRole("button", {
      name: "按文件查看",
    });
    expect(
      getWorkspaceDiff.mock.calls.map(([request]) => request.selection),
    ).toEqual([{ kind: "patch" }]);
    expect(screen.queryByRole("group", { name: "变更文件导航" })).toBeNull();
    await user.click(viewByFile);
    expect(screen.getByRole("button", { name: "返回变更视图" })).toHaveFocus();
    expect(await screen.findByText("该文件的 Diff 过大")).toBeInTheDocument();
    expect(screen.getByText(/共 3 个变更文件/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "文件" })).toBeInTheDocument();
    expect(
      getWorkspaceDiff.mock.calls.map(([request]) => request.selection),
    ).toEqual([
      { kind: "patch" },
      { kind: "files" },
      { kind: "file", path: "huge.txt", oldPath: null },
    ]);
    expect(
      screen.getByRole("button", { name: "在文件资源管理器中打开" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /deleted\.txt/ }));
    expect(await screen.findByText("该文件的 Diff 过大")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "在文件资源管理器中打开" }),
    ).toBeNull();
    await user.click(screen.getByRole("button", { name: /small\.txt/ }));
    expect(await screen.findByText("small change")).toBeInTheDocument();
    expect(screen.queryByText("该文件的 Diff 过大")).toBeNull();
    await user.click(screen.getByRole("button", { name: "刷新变更" }));
    await waitFor(() => {
      expect(
        getWorkspaceDiff.mock.calls.filter(
          ([request]) => request.selection.kind === "files",
        ),
      ).toHaveLength(2);
    });
    expect(
      getWorkspaceDiff.mock.calls.filter(
        ([request]) => request.selection.kind === "patch",
      ),
    ).toHaveLength(1);
    await user.click(screen.getByRole("button", { name: "返回变更视图" }));
    expect(screen.queryByRole("group", { name: "变更文件导航" })).toBeNull();
    expect(
      screen.getByRole("button", { name: "按文件查看" }),
    ).toBeInTheDocument();
  });

  it("refreshes the list when the file preview belongs to a different HEAD", async () => {
    let listHead = "old";
    let listUnavailable = false;
    const reads: string[] = [];
    mountReview(
      "moved-head",
      async ({ selection }) => {
        if (selection.kind === "patch") throw tooLarge();
        reads.push(selection.kind);
        if (selection.kind === "files") {
          if (listUnavailable) throw new Error("list unavailable");
          return {
            baseCommitId: patch.baseCommitId,
            headCommitId: listHead,
            kind: "files",
            files: [{ path: "small.txt", oldPath: null, status: "added" }],
          };
        }
        return {
          kind: "file",
          baseCommitId: patch.baseCommitId,
          headCommitId: patch.headCommitId,
          patch: patch.patch,
        };
      },
      1,
    );
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "变更" }));
    await user.click(await screen.findByRole("button", { name: "按文件查看" }));
    expect(await screen.findByText("Git 比较已更新")).toBeInTheDocument();
    expect(screen.queryByText("small change")).toBeNull();
    // The client retries ordinary errors, but the mismatched preview stays at one read.
    expect(reads).toEqual(["files", "file"]);

    listUnavailable = true;
    await user.click(screen.getByRole("button", { name: "重试" }));
    await screen.findByRole("alert");
    expect(screen.getByText("Git 比较已更新")).toBeInTheDocument();
    expect(reads).toEqual(["files", "file", "files", "files"]);

    listUnavailable = false;
    listHead = patch.headCommitId;
    await user.click(screen.getByRole("button", { name: "重试" }));
    expect(await screen.findByText("small change")).toBeInTheDocument();
    expect(reads).toEqual(["files", "file", "files", "files", "files", "file"]);
  });

  it("retries the preview after a successful list refresh with the same HEAD", async () => {
    const reads: string[] = [];
    let previewHead = "different";
    mountReview("same-head", async ({ selection }) => {
      if (selection.kind === "patch") throw tooLarge();
      reads.push(selection.kind);
      if (selection.kind === "files") {
        return {
          kind: "files",
          baseCommitId: null,
          headCommitId: patch.headCommitId,
          files: [{ path: "small.txt", oldPath: null, status: "added" }],
        };
      }
      return {
        kind: "file",
        baseCommitId: null,
        headCommitId: previewHead,
        patch: patch.patch,
      };
    });
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "变更" }));
    await user.click(await screen.findByRole("button", { name: "按文件查看" }));
    await screen.findByText("Git 比较已更新");
    previewHead = patch.headCommitId;
    await user.click(screen.getByRole("button", { name: "重试" }));
    expect(await screen.findByText("small change")).toBeInTheDocument();
    expect(reads).toEqual(["files", "file", "files", "file"]);
  });

  it("retries the original file when the selection changes during the list refresh", async () => {
    const list = {
      kind: "files",
      baseCommitId: null,
      headCommitId: patch.headCommitId,
      files: [
        { path: "small.txt", oldPath: "previous.txt", status: "renamed" },
        { path: "other.txt", oldPath: null, status: "added" },
      ],
    } satisfies GetWorkspaceDiffResponse;
    let resolveRefresh!: (refreshed: typeof list) => void;
    const refresh = new Promise<typeof list>((resolve) => {
      resolveRefresh = resolve;
    });
    let listReads = 0;
    let originalReads = 0;
    const getWorkspaceDiff = vi.fn<
      NonNullable<TestHandlers["getWorkspaceDiff"]>
    >(async ({ selection }) => {
      if (selection.kind === "patch") throw tooLarge();
      if (selection.kind === "files")
        return ++listReads === 1 ? list : refresh;
      const original = selection.path === "small.txt";
      return {
        kind: "file",
        baseCommitId: null,
        headCommitId:
          original && ++originalReads === 1 ? "different" : patch.headCommitId,
        patch: patch.patch.replace(
          "small change",
          `preview of ${selection.path}`,
        ),
      };
    });
    const queries = mountReview("retry-original", getWorkspaceDiff);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "变更" }));
    await user.click(await screen.findByRole("button", { name: "按文件查看" }));
    const retry = await screen.findByRole("button", { name: "重试" });
    await user.click(retry);
    expect(retry).toBeDisabled();
    expect(listReads).toBe(2);
    const other = screen.getByRole("button", { name: /other\.txt/ });
    await user.click(other);
    await screen.findByText("preview of other.txt");
    expect(originalReads).toBe(1);

    await act(async () => resolveRefresh(list));
    const originalSelection = {
      kind: "file",
      path: "small.txt",
      oldPath: "previous.txt",
    } as const;
    await waitFor(() => {
      expect(
        queries.getQueryData(
          diffKeys.workspaceDiffSelection(
            "retry-original",
            "unstaged",
            originalSelection,
            patch.headCommitId,
          ),
        ),
      ).toMatchObject({
        patch: expect.stringContaining("preview of small.txt"),
      });
    });
    expect(other).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText("preview of other.txt")).toBeInTheDocument();
    expect(
      getWorkspaceDiff.mock.calls.map(([request]) => request.selection),
    ).toEqual([
      { kind: "patch" },
      { kind: "files" },
      originalSelection,
      { kind: "files" },
      { kind: "file", path: "other.txt", oldPath: null },
      originalSelection,
    ]);
  });

  it("keeps a same-HEAD file preview readable after refresh fails and retries it", async () => {
    let failed = false;
    let content = patch.patch;
    mountReview("file-refresh", async ({ selection }) => {
      if (selection.kind === "patch") throw tooLarge();
      if (selection.kind === "files") {
        return {
          kind: "files",
          baseCommitId: null,
          headCommitId: "head",
          files: [{ path: "small.txt", oldPath: null, status: "added" }],
        };
      }
      if (failed) throw new Error("preview refresh failed");
      return {
        kind: "file",
        baseCommitId: null,
        headCommitId: "head",
        patch: content,
      };
    });
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "变更" }));
    await user.click(await screen.findByRole("button", { name: "按文件查看" }));
    await screen.findByText("small change");

    failed = true;
    await user.click(screen.getByRole("button", { name: "刷新变更" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "文件 Diff 刷新失败，正在显示上次加载的内容。",
    );
    expect(screen.getByText("small change")).toBeInTheDocument();

    failed = false;
    content = content.replace("small change", "fresh change");
    await user.click(screen.getByRole("button", { name: "重试" }));
    expect(await screen.findByText("fresh change")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("starts the new scope at its first file and caches previews under the overview HEAD", async () => {
    let head = "head";
    const queries = mountReview("preview-identity", async ({ selection }) => {
      if (selection.kind === "patch") throw tooLarge();
      if (selection.kind === "files") {
        return {
          kind: "files",
          baseCommitId: null,
          headCommitId: head,
          files: [
            { path: "alpha.txt", oldPath: null, status: "added" },
            { path: "small.txt", oldPath: null, status: "modified" },
          ],
        };
      }
      return {
        kind: "file",
        baseCommitId: null,
        headCommitId: head,
        patch: patch.patch.replace(
          "small change",
          `${selection.path} at ${head}`,
        ),
      };
    });
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "变更" }));
    await user.click(await screen.findByRole("button", { name: "按文件查看" }));
    await user.click(await screen.findByRole("button", { name: /small\.txt/ }));
    await screen.findByText("small.txt at head");
    act(() => screen.getByRole("combobox", { name: "变更范围" }).focus());
    await user.keyboard("{ArrowDown}");
    await user.click(await screen.findByRole("option", { name: "已暂存" }));
    await screen.findByText("alpha.txt at head");
    expect(screen.getByRole("button", { name: /alpha\.txt/ })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    const selection = {
      kind: "file",
      path: "alpha.txt",
      oldPath: null,
    } as const;
    head = "next-head";
    await user.click(screen.getByRole("button", { name: "刷新变更" }));
    await screen.findByText("alpha.txt at next-head");
    for (const revision of ["head", "next-head"]) {
      expect(
        queries.getQueryData(
          diffKeys.workspaceDiffSelection(
            "preview-identity",
            "staged",
            selection,
            revision,
          ),
        ),
      ).toMatchObject({ headCommitId: revision });
    }
  });

  it("keeps the listed HEAD preview when the file refresh reads a newer HEAD", async () => {
    let head = "head";
    let listUnavailable = false;
    mountReview("preview-mismatch-cache", async ({ selection }) => {
      if (selection.kind === "patch") throw tooLarge();
      if (selection.kind === "files") {
        if (listUnavailable) throw new Error("list unavailable");
        return {
          kind: "files",
          baseCommitId: null,
          headCommitId: head,
          files: [{ path: "small.txt", oldPath: null, status: "added" }],
        };
      }
      return {
        kind: "file",
        baseCommitId: null,
        headCommitId: head,
        patch: patch.patch.replace("small change", `content at ${head}`),
      };
    });
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "变更" }));
    await user.click(await screen.findByRole("button", { name: "按文件查看" }));
    await screen.findByText("content at head");
    head = "next-head";
    listUnavailable = true;
    await user.click(screen.getByRole("button", { name: "刷新变更" }));
    await screen.findByText("刷新变更清单后查看该文件。");
    expect(screen.getByText("content at head")).toBeInTheDocument();
    expect(screen.queryByText("content at next-head")).toBeNull();

    listUnavailable = false;
    await user.click(screen.getByRole("button", { name: "重试" }));
    await screen.findByText("content at next-head");
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

import { createElement, type ReactNode } from "react";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  RemoteContractError,
  type GetWorkspaceDiffResponse,
} from "@ora/contracts";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AppI18nProvider } from "../../i18n/i18n";
import { PlatformProvider } from "../../platform";
import { createStubPlatform } from "../../test/stub-platform";
import { useReviewStore } from "../../state/stores/review-store";
import { WorkspaceReviewLayout } from "../workspace/workspace-review-layout";
import { useTaskChangesNavigation } from "./task-changes-navigation-context";
import { ContractsClientContext } from "../../contracts-client-context";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import "../../i18n/i18n-instance";
import { TaskDiffView, type TaskDiffFileRequest } from "./task-diff-view";
import { DIFF_FILE_SCROLL_INSET_PX } from "./task-diff-scroll";

/** Builds a tiny new-file patch so tests can name the requested path independently of order. */
function addedFilePatch(path: string, body: string): string {
  return [
    `diff --git a/${path} b/${path}`,
    "new file mode 100644",
    "index 0000000..1111111",
    "--- /dev/null",
    `+++ b/${path}`,
    "@@ -0,0 +1,1 @@",
    `+${body}`,
    "",
  ].join("\n");
}

const FIRST_FILE = "docs/specs/2026-08-01-ora-spec-management-design.md";
const REQUESTED_FILE = "docs/specs/demo-spec.md";
const LAST_FILE = "docs/specs/test-spec.md";

const MULTI_FILE_PATCH = [
  addedFilePatch(FIRST_FILE, "# design"),
  addedFilePatch(REQUESTED_FILE, "# demo"),
  addedFilePatch(LAST_FILE, "# test"),
].join("");

/** Renders Changes with a mocked multi-file patch and an explicit file request. */
function renderRequestedDiff(fileRequest?: {
  path?: string;
  requestId?: number;
  line?: number;
  beforeDiff?: () => void;
  hasBaseline?: boolean;
  stageWorkspaceChanges?: TestHandlers["stageWorkspaceChanges"];
  unstageWorkspaceChanges?: TestHandlers["unstageWorkspaceChanges"];
  getWorkspaceStatus?: TestHandlers["getWorkspaceStatus"];
  getWorkspaceDiff?: TestHandlers["getWorkspaceDiff"];
  onFileNotFound?: (path: string) => void;
}) {
  const clientHandlers: TestHandlers = {
    ...(fileRequest?.stageWorkspaceChanges && {
      stageWorkspaceChanges: fileRequest.stageWorkspaceChanges,
    }),
    ...(fileRequest?.unstageWorkspaceChanges && {
      unstageWorkspaceChanges: fileRequest.unstageWorkspaceChanges,
    }),
    getWorkspaceStatus:
      fileRequest?.getWorkspaceStatus ?? (async () => ({ entries: [] })),
  };
  const client = createTestClient(clientHandlers);
  clientHandlers.getWorkspaceDiff =
    fileRequest?.getWorkspaceDiff ??
    (async () => {
      fileRequest?.beforeDiff?.();
      return {
        kind: "patch",
        contextLimited: false,
        baseCommitId: "base",
        headCommitId: "head",
        patch: MULTI_FILE_PATCH,
      };
    });
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: 0 } },
  });
  const wrapper = ({ children }: { children: ReactNode }) =>
    createElement(
      QueryClientProvider,
      { client: queryClient },
      createElement(
        ContractsClientContext.Provider,
        { value: client },
        createElement(AppI18nProvider, null, children),
      ),
    );
  const view = (request: TaskDiffFileRequest) => (
    <TaskDiffView
      workspaceId="task-1"
      hasBaseline={fileRequest?.hasBaseline ?? true}
      viewType="unified"
      fileTreeOpen
      fileRequest={request}
      onFileNotFound={fileRequest?.onFileNotFound}
      onFileTreeOpenChange={() => undefined}
    />
  );
  const rendered = render(
    view({
      path: fileRequest?.path ?? REQUESTED_FILE,
      workspaceRelative: true,
      requestId: fileRequest?.requestId ?? 1,
      line: fileRequest?.line,
    }),
    { wrapper },
  );
  return (request: TaskDiffFileRequest) => rendered.rerender(view(request));
}

const REQUESTED_FILE_OFFSET = 800;
const DIFF_VIEWPORT_HEIGHT = 400;

function diffTooLarge() {
  return new RemoteContractError(
    {
      code: "workspace_diff_too_large",
      params: {},
      requestId: "550e8400-e29b-41d4-a716-446655440000",
    },
    null,
  );
}

const requestedFileList = {
  kind: "files",
  baseCommitId: "base",
  headCommitId: "head",
  files: [{ path: REQUESTED_FILE, oldPath: null, status: "added" }],
} satisfies GetWorkspaceDiffResponse;

const requestedFilePreview = {
  kind: "file",
  baseCommitId: "base",
  headCommitId: "head",
  patch: addedFilePatch(REQUESTED_FILE, "# demo"),
} satisfies GetWorkspaceDiffResponse;

/** Empty box used before the Changes panel has a real layout. */
function emptyRect(): DOMRect {
  return {
    x: 0,
    y: 0,
    top: 0,
    left: 0,
    right: 0,
    bottom: 0,
    width: 0,
    height: 0,
    toJSON() {
      return {};
    },
  };
}

/** Axis-aligned box at `top` with the given size. */
function boxRect(top: number, width: number, height: number): DOMRect {
  return {
    x: 0,
    y: top,
    top,
    left: 0,
    right: width,
    bottom: top + height,
    width,
    height,
    toJSON() {
      return {};
    },
  };
}

function ChatLink() {
  const navigation = useTaskChangesNavigation();
  return (
    <button onClick={() => navigation?.openDiff(REQUESTED_FILE)}>Jump</button>
  );
}

describe("TaskDiffView file requests", () => {
  it.each(["patch", "files"])(
    "uses the repository prefix for nested projects in %s mode",
    async (mode) => {
      const paths = ["demo.md", "packages/app/demo.md", "unrelated/demo.md"];
      const missing = vi.fn();
      let failed = true;
      const request = renderRequestedDiff({
        hasBaseline: false,
        path: "demo.md",
        onFileNotFound: missing,
        getWorkspaceStatus: async () => {
          if (failed) throw new Error("status unavailable");
          return { entries: [], workspacePrefix: "packages/app" };
        },
        getWorkspaceDiff: async ({ selection }) => {
          if (selection.kind === "files")
            return {
              ...requestedFileList,
              files: paths.map((path) => ({
                path,
                oldPath: null,
                status: "added" as const,
              })),
            };
          if (selection.kind === "file")
            return {
              ...requestedFilePreview,
              patch: addedFilePatch(
                selection.path,
                "selected " + selection.path,
              ),
            };
          if (mode === "files") throw diffTooLarge();
          return {
            ...requestedFilePreview,
            kind: "patch",
            contextLimited: false,
            patch: paths
              .map((path) => addedFilePatch(path, "body " + path))
              .join(""),
          };
        },
      });
      const user = userEvent.setup();
      await screen.findByRole("alert");
      if (mode === "files") {
        await user.click(
          await screen.findByRole("button", { name: "按文件查看" }),
        );
        await screen.findByText("selected demo.md");
        request({
          requestId: 3,
          path: "demo.md",
          workspaceRelative: true,
          line: 1,
        });
        expect(
          document.querySelector(".diff-code-selected, .diff-selected"),
        ).toBeNull();
      }
      expect(missing).not.toHaveBeenCalled();
      failed = false;
      await user.click(screen.getByRole("button", { name: "刷新变更" }));
      if (mode === "files") {
        await screen.findByText("selected packages/app/demo.md");
        await waitFor(() =>
          expect(
            document.querySelector(".diff-code-selected, .diff-selected"),
          ).toHaveTextContent("selected packages/app/demo.md"),
        );
      } else {
        await waitFor(() =>
          expect(
            screen
              .getAllByRole("button", { name: "demo.md" })
              .find((b) => b.getAttribute("aria-current") === "page"),
          ).toHaveAttribute("title", "packages/app/demo.md"),
        );
      }
      expect(missing).not.toHaveBeenCalled();
      request({
        requestId: 2,
        path: "missing.md",
        workspaceRelative: true,
        line: 7,
      });
      await waitFor(() =>
        expect(missing).toHaveBeenCalledWith("missing.md", { line: 7 }),
      );
    },
  );

  it("prefers the exact file over an earlier suffix and resolves rename sources", async () => {
    const request = renderRequestedDiff({
      path: "demo.md",
      getWorkspaceDiff: async () => ({
        kind: "patch",
        contextLimited: false,
        baseCommitId: "base",
        headCommitId: "head",
        patch:
          addedFilePatch("nested/demo.md", "nested") +
          addedFilePatch("demo.md", "root") +
          "diff --git a/old.md b/new.md\nsimilarity index 100%\nrename from old.md\nrename to new.md\n",
      }),
    });
    const targets = await screen.findAllByRole("button", { name: "demo.md" });
    expect(targets[1]).toHaveAttribute("aria-current", "page");
    request({ path: "old.md", requestId: 2 });
    expect(screen.getByRole("button", { name: "new.md" })).toHaveAttribute(
      "aria-current",
      "page",
    );
  });

  it("requests the most specific renamed path in large Changes", async () => {
    const previews: string[] = [];
    renderRequestedDiff({
      path: "C:/Repo/docs/old.md",
      getWorkspaceDiff: async ({ selection }) => {
        if (selection.kind === "patch") throw diffTooLarge();
        if (selection.kind === "files")
          return {
            ...requestedFileList,
            files: [
              { path: "old.md", oldPath: null, status: "added" },
              {
                path: REQUESTED_FILE,
                oldPath: "docs/old.md",
                status: "renamed",
              },
            ],
          };
        previews.push(selection.path);
        return requestedFilePreview;
      },
    });
    await userEvent
      .setup()
      .click(await screen.findByRole("button", { name: "按文件查看" }));
    await screen.findByText("# demo");
    expect(previews).toEqual([REQUESTED_FILE]);
  });

  it("preserves the chat request across an initial size limit and only shows unresolved requests after a list refresh failure", async () => {
    let failList = true;
    const onFileNotFound = vi.fn();
    const requestFile = renderRequestedDiff({
      onFileNotFound,
      getWorkspaceDiff: async ({ selection }) => {
        if (selection.kind === "patch") throw diffTooLarge();
        if (selection.kind === "files") {
          if (failList) throw new Error("list unavailable");
          return requestedFileList;
        }
        return requestedFilePreview;
      },
    });
    const user = userEvent.setup();
    const viewByFile = await screen.findByRole("button", {
      name: "按文件查看",
    });
    expect(
      screen.getByText(`按文件查看后将继续定位 ${REQUESTED_FILE}。`),
    ).toBeInTheDocument();
    expect(onFileNotFound).not.toHaveBeenCalled();
    await user.click(viewByFile);
    expect(
      await screen.findByText(`刷新成功后将继续定位 ${REQUESTED_FILE}。`),
    ).toBeInTheDocument();
    failList = false;
    await user.click(screen.getByRole("button", { name: "重试" }));
    await screen.findByText("# demo");
    expect(screen.queryByText(/按文件查看后将继续定位/)).toBeNull();

    failList = true;
    await user.click(screen.getByRole("button", { name: "刷新变更" }));
    expect(await screen.findByRole("alert")).not.toHaveTextContent(
      "将继续定位",
    );
    requestFile({ path: "missing.txt", requestId: 2 });
    expect(screen.getByRole("alert")).toHaveTextContent(
      "刷新成功后将继续定位 missing.txt。",
    );
    expect(onFileNotFound).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: /demo-spec\.md/ }));
    expect(screen.getByRole("alert")).not.toHaveTextContent("将继续定位");
    requestFile({ path: "missing.txt", requestId: 3 });
    expect(screen.getByRole("alert")).toHaveTextContent(
      "刷新成功后将继续定位 missing.txt。",
    );

    failList = false;
    await user.click(screen.getByRole("button", { name: "刷新变更" }));
    await waitFor(() => {
      expect(onFileNotFound).toHaveBeenCalledExactlyOnceWith(
        "missing.txt",
        undefined,
      );
    });
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it.each([
    [true, false],
    [false, false],
    [true, true],
    [false, true],
  ])(
    "waits for a pending index write before following a chat link (stage=%s, retry=%s)",
    async (stage, retry) => {
      let fail = retry;
      let indexed = !stage;
      let finish!: () => void;
      const pending = new Promise<void>((resolve) => {
        finish = resolve;
      });
      const missing = vi.fn();
      const request = renderRequestedDiff({
        hasBaseline: false,
        onFileNotFound: missing,
        stageWorkspaceChanges: async () => {
          await pending;
          indexed = true;
          return { stagedPaths: [REQUESTED_FILE] };
        },
        unstageWorkspaceChanges: async () => {
          await pending;
          indexed = false;
          return { unstagedPaths: [REQUESTED_FILE] };
        },
        getWorkspaceStatus: async () => ({
          entries: [
            { path: REQUESTED_FILE, isStaged: indexed, isUntracked: false },
          ],
        }),
        getWorkspaceDiff: async ({ scope }) => {
          if (indexed === stage && fail) throw new Error("failed refresh");
          return {
            ...requestedFilePreview,
            kind: "patch",
            contextLimited: false,
            patch:
              (scope === "staged") === indexed
                ? addedFilePatch(
                    REQUESTED_FILE,
                    indexed ? "indexed" : "working",
                  )
                : addedFilePatch(FIRST_FILE, "unrelated"),
          };
        },
      });
      await screen.findByText(stage ? "working" : "indexed");
      await userEvent.setup().click(
        await screen.findByRole("button", {
          name: stage ? "暂存 demo-spec.md" : "取消暂存 demo-spec.md",
        }),
      );
      request({ requestId: 2, path: REQUESTED_FILE });
      await act(async () => {
        finish();
      });
      if (retry) {
        const button = await screen.findByRole("button", { name: "重试" });
        fail = false;
        await userEvent.setup().click(button);
      }
      await screen.findByText(
        stage ? "indexed" : "working",
        {},
        { timeout: 1800 },
      );
      expect(missing).not.toHaveBeenCalled();
    },
  );

  it("locates a staged main-workspace edit and returns to unstaged for a different link", async () => {
    const missing = vi.fn();
    const request = renderRequestedDiff({
      hasBaseline: false,
      onFileNotFound: missing,
      getWorkspaceStatus: async () => ({
        entries: [
          { path: REQUESTED_FILE, isStaged: true, isUntracked: false },
          { path: FIRST_FILE, isStaged: false, isUntracked: false },
        ],
      }),
      getWorkspaceDiff: async ({ scope }) => ({
        ...requestedFilePreview,
        kind: "patch",
        contextLimited: false,
        patch:
          scope === "staged"
            ? addedFilePatch(REQUESTED_FILE, "indexed")
            : addedFilePatch(FIRST_FILE, "working"),
      }),
    });
    await screen.findByText("indexed");
    request({ requestId: 2, path: FIRST_FILE });
    await screen.findByText("working");
    expect(missing).not.toHaveBeenCalled();
  });

  it.each([3, 30])(
    "restores the last preview in a %i-file patch",
    async (count) => {
      let oversized = true;
      const paths = Array.from({ length: count }, (_, i) => `file-${i}.txt`);
      const last = paths[count - 1]!;
      const scrollTo = mockScrollLayout(last, () => true);
      renderRequestedDiff({
        path: paths[0],
        getWorkspaceDiff: async ({ selection }) => {
          if (selection.kind === "files")
            return {
              ...requestedFileList,
              files: paths.map((path) => ({
                path,
                oldPath: null,
                status: "added" as const,
              })),
            };
          if (selection.kind === "file")
            return {
              ...requestedFilePreview,
              patch: addedFilePatch(
                selection.path,
                "preview " + selection.path,
              ),
            };
          if (oversized) throw diffTooLarge();
          return {
            ...requestedFilePreview,
            kind: "patch",
            contextLimited: false,
            patch: paths
              .map((path) => addedFilePatch(path, "full " + path))
              .join(""),
          };
        },
      });
      const user = userEvent.setup();
      await user.click(
        await screen.findByRole("button", { name: "按文件查看" }),
      );
      await user.click(
        await screen.findByRole("button", { name: new RegExp(last) }),
      );
      await screen.findByText("preview " + last);
      scrollTo.mockClear();
      oversized = false;
      await user.click(screen.getByRole("button", { name: "返回变更视图" }));
      await screen.findByText("full " + last);
      if (count === 3)
        await waitFor(() =>
          expect(scrollTo).toHaveBeenCalledWith({
            top: REQUESTED_FILE_OFFSET - DIFF_FILE_SCROLL_INSET_PX,
            behavior: "auto",
          }),
        );
    },
  );

  it.each(["unstaged", "staged"] as const)(
    "keeps a resolved %s chat jump across expansion and restore, but allows a new jump",
    async (targetScope) => {
      let patch = MULTI_FILE_PATCH;
      const client = createTestClient({
        getWorkspaceStatus: async () => ({
          entries:
            patch === MULTI_FILE_PATCH
              ? [
                  {
                    path: REQUESTED_FILE,
                    isStaged: targetScope === "staged",
                    isUntracked: false,
                  },
                ]
              : [],
        }),
        getWorkspaceDiff: async ({ scope }) => ({
          kind: "patch",
          contextLimited: false,
          baseCommitId: null,
          headCommitId: "head",
          patch: scope === targetScope ? patch : "",
        }),
      });
      const user = userEvent.setup();
      const queryClient = new QueryClient({
        defaultOptions: { queries: { retry: false } },
      });
      render(
        <QueryClientProvider client={queryClient}>
          <ContractsClientContext.Provider value={client}>
            <PlatformProvider adapter={createStubPlatform()}>
              <AppI18nProvider>
                <WorkspaceReviewLayout
                  context={{
                    kind: "project",
                    projectId: "p",
                    workspaceId: "task-1",
                  }}
                >
                  <ChatLink />
                </WorkspaceReviewLayout>
              </AppI18nProvider>
            </PlatformProvider>
          </ContractsClientContext.Provider>
        </QueryClientProvider>,
      );
      const click = async (name: string) =>
        user.click(await screen.findByRole("button", { name }));
      await click("Jump");
      await screen.findByText("# demo");
      await click("宽屏展开变更面板");
      await screen.findByText("# demo");
      await click("还原变更面板");
      await screen.findByText("# demo");
      patch = addedFilePatch(FIRST_FILE, "# remaining");
      await click("刷新变更");
      await screen.findByText("# remaining");
      await click("宽屏展开变更面板");
      await click("还原变更面板");
      await screen.findByText("# remaining");
      await click("Jump");
      await waitFor(() =>
        expect(useReviewStore.getState().byContext["project:p"]?.panel).toBe(
          "files",
        ),
      );
    },
  );

  it("does not resolve a cached miss before the current refresh returns", async () => {
    let finish!: (response: GetWorkspaceDiffResponse) => void;
    const pending = new Promise<GetWorkspaceDiffResponse>((resolve) => {
      finish = resolve;
    });
    const onFileNotFound = vi.fn();
    let refresh = false;
    const jump = renderRequestedDiff({
      onFileNotFound,
      getWorkspaceDiff: async () =>
        refresh
          ? pending
          : { ...requestedFilePreview, kind: "patch", contextLimited: false },
    });
    await screen.findByText("# demo");
    refresh = true;
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "刷新变更" }));
    jump({ requestId: 2, path: LAST_FILE });
    expect(onFileNotFound).not.toHaveBeenCalled();
    await act(async () =>
      finish({
        ...requestedFilePreview,
        kind: "patch",
        contextLimited: false,
        patch: MULTI_FILE_PATCH,
      }),
    );
    await screen.findByText("# test");
    expect(onFileNotFound).not.toHaveBeenCalled();
  });

  it.each(["project", "task"] as const)(
    "keeps a restored %s review on its actual diff when the saved file is gone",
    async (kind) => {
      const workspaceId = "task-1";
      const context = { kind, projectId: "p", taskId: "t", workspaceId };
      const key = kind === "project" ? "project:p" : "task:t";
      useReviewStore.getState().upsertContext(key, {
        open: true,
        panel: "changes",
        files: { changes: { path: "old.ts" } },
      });
      const getWorkspaceDiff = vi.fn<
        NonNullable<TestHandlers["getWorkspaceDiff"]>
      >(async () => ({
        kind: "patch",
        contextLimited: false,
        baseCommitId: kind === "task" ? "base" : null,
        headCommitId: "head",
        patch: MULTI_FILE_PATCH,
      }));
      const client = createTestClient({
        getWorkspaceDiff,
        getWorkspaceStatus: async () => ({ entries: [] }),
      });
      const queryClient = new QueryClient({
        defaultOptions: { queries: { retry: false } },
      });
      render(
        <QueryClientProvider client={queryClient}>
          <ContractsClientContext.Provider value={client}>
            <PlatformProvider adapter={createStubPlatform()}>
              <AppI18nProvider>
                <WorkspaceReviewLayout context={context}>
                  <main>Chat</main>
                </WorkspaceReviewLayout>
              </AppI18nProvider>
            </PlatformProvider>
          </ContractsClientContext.Provider>
        </QueryClientProvider>,
      );
      await screen.findByText("# demo");
      expect(getWorkspaceDiff.mock.calls[0]?.[0]).toEqual({
        workspaceId,
        scope: kind === "project" ? "unstaged" : "branch",
        selection: { kind: "patch" },
      });
      expect(useReviewStore.getState().byContext[key]?.panel).toBe("changes");
    },
  );

  it.each(["patch", "files"])(
    "stays in Changes after a resolved %s jump disappears on refresh",
    async (mode) => {
      let removed = false;
      const onFileNotFound = vi.fn();
      renderRequestedDiff({
        onFileNotFound,
        getWorkspaceDiff: async ({ selection }) => {
          const path = removed ? FIRST_FILE : REQUESTED_FILE;
          const patch = addedFilePatch(
            path,
            removed ? "# remaining" : "# demo",
          );
          if (selection.kind === "patch") {
            if (mode === "files") throw diffTooLarge();
            return {
              ...requestedFilePreview,
              kind: "patch",
              contextLimited: false,
              patch,
            };
          }
          if (selection.kind === "files")
            return {
              ...requestedFileList,
              files: [{ path, oldPath: null, status: "added" }],
            };
          return { ...requestedFilePreview, patch };
        },
      });
      const user = userEvent.setup();
      if (mode === "files")
        await user.click(
          await screen.findByRole("button", { name: "按文件查看" }),
        );
      await screen.findByText("# demo");
      removed = true;
      await user.click(screen.getByRole("button", { name: "刷新变更" }));
      await screen.findByText("# remaining");
      expect(onFileNotFound).not.toHaveBeenCalled();
    },
  );

  it("continues a pending chat request by file when a cached patch refresh exceeds the limit", async () => {
    let patchTooLarge = false;
    const onFileNotFound = vi.fn();
    const requestFile = renderRequestedDiff({
      path: FIRST_FILE,
      onFileNotFound,
      getWorkspaceDiff: async ({ selection }) => {
        if (selection.kind === "files") return requestedFileList;
        if (selection.kind === "file") return requestedFilePreview;
        if (patchTooLarge) throw diffTooLarge();
        return {
          kind: "patch",
          contextLimited: false,
          baseCommitId: "base",
          headCommitId: "head",
          patch: addedFilePatch(FIRST_FILE, "# design"),
        };
      },
    });
    const user = userEvent.setup();
    await screen.findByText("# design");
    patchTooLarge = true;
    await user.click(screen.getByRole("button", { name: "刷新变更" }));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("文件数和增删行数可能已过期");
    requestFile({ path: REQUESTED_FILE, requestId: 2 });
    expect(alert).toHaveTextContent(
      `按文件查看后将继续定位 ${REQUESTED_FILE}。`,
    );
    expect(screen.getByText("# design")).toBeInTheDocument();
    expect(onFileNotFound).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "按文件查看" }));
    expect(await screen.findByText("# demo")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(onFileNotFound).not.toHaveBeenCalled();
  });

  it.each(["added", "deleted"] as const)(
    "keeps the cached %s file preview when a refresh exceeds the size limit",
    async (status) => {
      let previewTooLarge = false;
      const onFileNotFound = vi.fn();
      renderRequestedDiff({
        onFileNotFound,
        getWorkspaceDiff: async ({ selection }) => {
          if (selection.kind === "patch") throw diffTooLarge();
          if (selection.kind === "files") {
            return {
              ...requestedFileList,
              files: [{ path: REQUESTED_FILE, oldPath: null, status }],
            };
          }
          if (previewTooLarge) throw diffTooLarge();
          if (status === "added") return requestedFilePreview;
          return {
            ...requestedFilePreview,
            patch: requestedFilePreview.patch
              .replace("new file mode", "deleted file mode")
              .replace("--- /dev/null", `--- a/${REQUESTED_FILE}`)
              .replace(`+++ b/${REQUESTED_FILE}`, "+++ /dev/null")
              .replace("@@ -0,0 +1,1 @@", "@@ -1,1 +0,0 @@")
              .replace("+# demo", "-# demo"),
          };
        },
      });
      const user = userEvent.setup();
      await user.click(
        await screen.findByRole("button", { name: "按文件查看" }),
      );
      await screen.findByText("# demo");
      previewTooLarge = true;
      await user.click(screen.getByRole("button", { name: "刷新变更" }));
      expect(await screen.findByRole("alert")).toHaveTextContent(
        "文件 Diff 超出预览上限，正在显示上次加载的内容。",
      );
      expect(screen.getByText("# demo")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "重试" })).toBeNull();
      const open = screen.queryByRole("button", {
        name: "在文件资源管理器中打开",
      });
      if (status === "deleted") {
        expect(open).toBeNull();
        expect(onFileNotFound).not.toHaveBeenCalled();
      } else {
        expect(open).toBeInTheDocument();
        await user.click(open!);
        expect(onFileNotFound).toHaveBeenCalledExactlyOnceWith(REQUESTED_FILE);
      }
    },
  );

  it("does not ask to continue locating a chat request already applied before a scope change", async () => {
    const requestFile = renderRequestedDiff({
      getWorkspaceDiff: async ({ scope }) => {
        if (scope === "staged") throw diffTooLarge();
        return {
          kind: "patch",
          contextLimited: false,
          baseCommitId: "base",
          headCommitId: "head",
          patch: MULTI_FILE_PATCH,
        };
      },
    });
    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "demo-spec.md" }),
      ).toHaveAttribute("aria-current", "page");
    });
    const user = userEvent.setup();
    act(() => screen.getByRole("combobox", { name: "变更范围" }).focus());
    await user.keyboard("{ArrowDown}");
    await user.click(await screen.findByRole("option", { name: "已暂存" }));
    await screen.findByRole("button", { name: "按文件查看" });
    expect(screen.queryByText(/按文件查看后将继续定位/)).toBeNull();

    requestFile({ path: LAST_FILE, requestId: 2 });
    expect(
      screen.getByText(`按文件查看后将继续定位 ${LAST_FILE}。`),
    ).toBeInTheDocument();
  });

  it("keeps a chat file request pending through a failed diff read and applies it on retry", async () => {
    let fail = true;
    const onFileNotFound = vi.fn();
    renderRequestedDiff({
      beforeDiff: () => {
        if (fail) throw new Error("patch unavailable");
      },
      onFileNotFound,
    });
    const retry = await screen.findByRole("button", { name: "重试" });
    expect(screen.queryByText(/按文件查看后将继续定位/)).toBeNull();
    expect(onFileNotFound).not.toHaveBeenCalled();
    fail = false;
    await userEvent.setup().click(retry);
    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "demo-spec.md" }),
      ).toHaveAttribute("aria-current", "page");
    });
    expect(onFileNotFound).not.toHaveBeenCalled();
  });

  it("uses cached matches after a failed refresh and waits before falling back for missing paths", async () => {
    let fail = false;
    const onFileNotFound = vi.fn();
    const requestFile = renderRequestedDiff({
      path: FIRST_FILE,
      beforeDiff: () => {
        if (fail) throw new Error("patch unavailable");
      },
      onFileNotFound,
    });
    const target = await screen.findByRole("button", { name: "demo-spec.md" });
    expect(target).not.toHaveAttribute("aria-current");
    fail = true;
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "刷新变更" }));
    const retry = await screen.findByRole("button", { name: "重试" });
    requestFile({ path: "C:\\Repo\\DOCS\\Specs\\DEMO-SPEC.md", requestId: 2 });
    expect(target).toHaveAttribute("aria-current", "page");
    requestFile({ path: "missing.txt", requestId: 3 });
    expect(screen.getByRole("alert")).toHaveTextContent(
      "刷新成功后将继续定位 missing.txt。",
    );
    expect(onFileNotFound).not.toHaveBeenCalled();
    fail = false;
    await user.click(retry);
    await waitFor(() =>
      expect(onFileNotFound).toHaveBeenCalledWith("missing.txt", undefined),
    );
  });

  const nativeGetBoundingClientRect =
    HTMLElement.prototype.getBoundingClientRect;

  afterEach(() => {
    useReviewStore.setState({ byContext: {} });
    vi.restoreAllMocks();
    HTMLElement.prototype.getBoundingClientRect = nativeGetBoundingClientRect;
    Reflect.deleteProperty(HTMLElement.prototype, "scrollTo");
    Reflect.deleteProperty(HTMLElement.prototype, "clientHeight");
    Reflect.deleteProperty(HTMLElement.prototype, "offsetHeight");
    Reflect.deleteProperty(HTMLElement.prototype, "offsetTop");
    Reflect.deleteProperty(HTMLElement.prototype, "scrollTop");
    Reflect.deleteProperty(HTMLElement.prototype, "scrollLeft");
  });

  it("keeps the requested file selected after the changes list mounts", async () => {
    renderRequestedDiff();

    const requested = await screen.findByRole("button", {
      name: "demo-spec.md",
    });
    await waitFor(() => {
      expect(requested).toHaveAttribute("aria-current", "page");
    });
    expect(
      screen.getByRole("button", {
        name: "2026-08-01-ora-spec-management-design.md",
      }),
    ).not.toHaveAttribute("aria-current");
    expect(
      screen.getByRole("button", { name: "test-spec.md" }),
    ).not.toHaveAttribute("aria-current");
  });

  function mockScrollLayout(path: string, ready: () => boolean) {
    const scrollTo = vi.fn();

    Object.defineProperty(HTMLElement.prototype, "scrollTo", {
      configurable: true,
      writable: true,
      value(this: HTMLElement, arg?: ScrollToOptions | number) {
        if (
          this.classList.contains("ora-diff-scroll-region") &&
          typeof arg === "object"
        ) {
          scrollTo(arg);
        }
      },
    });

    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get() {
        if (!this.classList?.contains("ora-diff-scroll-region")) return 0;
        return ready() ? DIFF_VIEWPORT_HEIGHT : 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get() {
        if (!ready()) return 0;
        if (this.getAttribute?.("data-diff-path") === path) return 120;
        if (this.classList?.contains("ora-diff-scroll-region"))
          return DIFF_VIEWPORT_HEIGHT;
        return 100;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "offsetTop", {
      configurable: true,
      get() {
        if (!ready()) return 0;
        return this.getAttribute?.("data-diff-path") === path
          ? REQUESTED_FILE_OFFSET
          : 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "scrollTop", {
      configurable: true,
      get() {
        return 0;
      },
    });
    HTMLElement.prototype.getBoundingClientRect = function () {
      if (!ready()) return emptyRect();
      if (this.classList.contains("ora-diff-scroll-region")) {
        return boxRect(0, 800, DIFF_VIEWPORT_HEIGHT);
      }
      if (this.getAttribute("data-diff-path") === path) {
        return boxRect(REQUESTED_FILE_OFFSET, 800, 120);
      }
      return nativeGetBoundingClientRect.call(this);
    };
    return scrollTo;
  }

  it("scrolls the requested file section into view after the panel lays out", async () => {
    let layoutReady = false;
    const scrollTo = mockScrollLayout(REQUESTED_FILE, () => layoutReady);
    renderRequestedDiff();

    const requested = await screen.findByRole("button", {
      name: "demo-spec.md",
    });
    await waitFor(() => {
      expect(requested).toHaveAttribute("aria-current", "page");
    });

    layoutReady = true;
    await act(async () => {
      await new Promise<void>((resolve) => {
        requestAnimationFrame(() => resolve());
      });
      await new Promise<void>((resolve) => {
        requestAnimationFrame(() => resolve());
      });
    });

    await waitFor(() => {
      expect(scrollTo).toHaveBeenCalledWith({
        top: REQUESTED_FILE_OFFSET - DIFF_FILE_SCROLL_INSET_PX,
        behavior: "auto",
      });
    });
  });

  it("centers the requested line without shifting the diff sideways", async () => {
    const scrollTo = vi.fn();
    Object.defineProperty(HTMLElement.prototype, "scrollTo", {
      configurable: true,
      writable: true,
      value(arg?: ScrollToOptions | number) {
        if (typeof arg === "object" && arg !== null) scrollTo(arg);
      },
    });
    // The scrollport reports a stable rounded geometry so the vertical center
    // is deterministic, while a non-zero scrollLeft proves it is preserved.
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get() {
        return this.classList?.contains("ora-diff-scroll-region")
          ? DIFF_VIEWPORT_HEIGHT
          : 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get() {
        return 120;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "offsetTop", {
      configurable: true,
      get() {
        return 800;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "scrollTop", {
      configurable: true,
      get() {
        return 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "scrollLeft", {
      configurable: true,
      get() {
        return 120;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "getBoundingClientRect", {
      configurable: true,
      value: function (this: HTMLElement) {
        if (this.classList?.contains("ora-diff-scroll-region")) {
          return boxRect(0, 800, DIFF_VIEWPORT_HEIGHT);
        }
        if (
          this.classList?.contains("diff-code-selected") ||
          this.classList?.contains("diff-selected")
        ) {
          return boxRect(1000, 800, 120);
        }
        return nativeGetBoundingClientRect.call(this);
      },
    });

    const patch = [
      "diff --git a/src/main.rs b/src/main.rs",
      "new file mode 100644",
      "index 0000000..1111111",
      "--- /dev/null",
      "+++ b/src/main.rs",
      "@@ -0,0 +1,3 @@",
      "+fn main() {",
      '+    println!("hi");',
      "+}",
      "",
    ].join("\n");
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    clientHandlers.getWorkspaceDiff = async () => ({
      kind: "patch",
      contextLimited: false,
      baseCommitId: "base",
      headCommitId: "head",
      patch,
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false, staleTime: 0 } },
    });
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(
          ContractsClientContext.Provider,
          { value: client },
          createElement(AppI18nProvider, null, children),
        ),
      );
    const { container } = render(
      <TaskDiffView
        workspaceId="task-1"
        hasBaseline
        viewType="unified"
        fileTreeOpen
        fileRequest={{ path: "src/main.rs", requestId: 1, line: 2 }}
        onFileTreeOpenChange={() => undefined}
      />,
      { wrapper },
    );

    const requested = await screen.findByRole("button", { name: "main.rs" });
    await waitFor(() => {
      expect(requested).toHaveAttribute("aria-current", "page");
    });
    await waitFor(() => {
      expect(
        container.querySelector(".diff-code-selected, .diff-selected"),
      ).not.toBeNull();
    });
    // 1000 - 0 + 0 = 1000 content offset; center pulls it up by
    // (400 - 120) / 2 = 140 while keeping the original scrollLeft of 120.
    expect(scrollTo).toHaveBeenCalledWith({ top: 860, left: 120 });
  });

  it("highlights every new-side line in a cited range", async () => {
    const patch = [
      "diff --git a/src/main.rs b/src/main.rs",
      "new file mode 100644",
      "index 0000000..1111111",
      "--- /dev/null",
      "+++ b/src/main.rs",
      "@@ -0,0 +1,3 @@",
      "+fn main() {",
      '+    println!("hi");',
      "+}",
      "",
    ].join("\n");
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    clientHandlers.getWorkspaceDiff = async () => ({
      kind: "patch",
      contextLimited: false,
      baseCommitId: "base",
      headCommitId: "head",
      patch,
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false, staleTime: 0 } },
    });
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(
          ContractsClientContext.Provider,
          { value: client },
          createElement(AppI18nProvider, null, children),
        ),
      );
    const { container } = render(
      <TaskDiffView
        workspaceId="task-1"
        hasBaseline
        viewType="unified"
        fileTreeOpen
        fileRequest={{
          path: "src/main.rs",
          requestId: 1,
          line: 1,
          endLine: 3,
        }}
        onFileTreeOpenChange={() => undefined}
      />,
      { wrapper },
    );

    await waitFor(() => {
      expect(
        container.querySelectorAll(".diff-code-selected, .diff-selected"),
      ).toHaveLength(3);
    });
  });

  it("highlights an old-side cited range on the delete rows", async () => {
    const patch = [
      "diff --git a/src/example.ts b/src/example.ts",
      "index 1111111..2222222 100644",
      "--- a/src/example.ts",
      "+++ b/src/example.ts",
      "@@ -1,3 +1,3 @@",
      " keep",
      "-removed",
      "+added",
      "",
    ].join("\n");
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    clientHandlers.getWorkspaceDiff = async () => ({
      kind: "patch",
      contextLimited: false,
      baseCommitId: "base",
      headCommitId: "head",
      patch,
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false, staleTime: 0 } },
    });
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(
          ContractsClientContext.Provider,
          { value: client },
          createElement(AppI18nProvider, null, children),
        ),
      );
    const { container } = render(
      <TaskDiffView
        workspaceId="task-1"
        hasBaseline
        viewType="unified"
        fileTreeOpen
        fileRequest={{
          path: "src/example.ts",
          requestId: 1,
          line: 2,
          endLine: 2,
          side: "old",
        }}
        onFileTreeOpenChange={() => undefined}
      />,
      { wrapper },
    );

    await waitFor(() => {
      expect(
        container.querySelectorAll(".diff-code-selected, .diff-selected")
          .length,
      ).toBeGreaterThan(0);
    });
    const selectedText = [
      ...container.querySelectorAll(".diff-code-selected, .diff-selected"),
    ]
      .map((node) => node.textContent ?? "")
      .join("");
    expect(selectedText).toContain("removed");
    expect(selectedText).not.toContain("added");
  });

  it("clears the jump highlight when clicking another diff line", async () => {
    const patch = [
      "diff --git a/src/main.rs b/src/main.rs",
      "new file mode 100644",
      "index 0000000..1111111",
      "--- /dev/null",
      "+++ b/src/main.rs",
      "@@ -0,0 +1,3 @@",
      "+fn main() {",
      '+    println!("hi");',
      "+}",
      "",
    ].join("\n");
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    clientHandlers.getWorkspaceDiff = async () => ({
      kind: "patch",
      contextLimited: false,
      baseCommitId: "base",
      headCommitId: "head",
      patch,
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false, staleTime: 0 } },
    });
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(
          ContractsClientContext.Provider,
          { value: client },
          createElement(AppI18nProvider, null, children),
        ),
      );
    const { container } = render(
      <TaskDiffView
        workspaceId="task-1"
        hasBaseline
        viewType="unified"
        fileTreeOpen
        fileRequest={{ path: "src/main.rs", requestId: 1, line: 2 }}
        onFileTreeOpenChange={() => undefined}
      />,
      { wrapper },
    );

    await waitFor(() => {
      expect(
        container.querySelector(".diff-code-selected, .diff-selected"),
      ).not.toBeNull();
    });
    const unselected = [...container.querySelectorAll(".diff-code")].find(
      (node) =>
        !node.classList.contains("diff-code-selected") &&
        !node.classList.contains("diff-selected"),
    );
    expect(unselected).toBeDefined();
    fireEvent.mouseDown(unselected!, { button: 0 });

    expect(
      container.querySelector(".diff-code-selected, .diff-selected"),
    ).toBeNull();
  });

  it("still selects the file when the requested line is absent from the patch", async () => {
    renderRequestedDiff({ line: 99 });

    const requested = await screen.findByRole("button", {
      name: "demo-spec.md",
    });
    await waitFor(() => {
      expect(requested).toHaveAttribute("aria-current", "page");
    });
    expect(
      document.querySelector(".diff-code-selected, .diff-selected"),
    ).toBeNull();
  });
});

describe("TaskDiffView collapsed context", () => {
  it("expands a collapsed unchanged block without crashing", async () => {
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    const longContextPatch = [
      "diff --git a/src/example.ts b/src/example.ts",
      "index 1111111..2222222 100644",
      "--- a/src/example.ts",
      "+++ b/src/example.ts",
      "@@ -1,20 +1,20 @@",
      ...Array.from({ length: 9 }, (_, index) => ` line ${index + 1}`),
      "-const value = 10;",
      "+const value = 20;",
      ...Array.from({ length: 10 }, (_, index) => ` line ${index + 11}`),
      "",
    ].join("\n");
    clientHandlers.getWorkspaceDiff = async () => ({
      kind: "patch",
      contextLimited: false,
      baseCommitId: "base",
      headCommitId: "head",
      patch: longContextPatch,
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false, staleTime: 0 } },
    });
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(
          ContractsClientContext.Provider,
          { value: client },
          createElement(AppI18nProvider, null, children),
        ),
      );

    render(
      <TaskDiffView
        workspaceId="task-1"
        hasBaseline
        viewType="unified"
        fileTreeOpen={false}
        onFileTreeOpenChange={() => undefined}
      />,
      { wrapper },
    );

    const expandButtons = await screen.findAllByRole("button", {
      name: /展开 \d+ 行未修改内容|Expand \d+ unchanged lines/,
    });
    expect(expandButtons.length).toBeGreaterThan(0);
    await act(async () => {
      expandButtons[0]!.click();
    });
    await waitFor(() => {
      expect(
        screen.queryAllByRole("button", {
          name: /展开 \d+ 行未修改内容|Expand \d+ unchanged lines/,
        }).length,
      ).toBeLessThan(expandButtons.length);
    });
  });
});

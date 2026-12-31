import { createElement, type ReactNode } from "react";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import {
  RemoteContractError,
  type ListWorkspaceDirectoryResponse,
} from "@ora/contracts";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { describe, expect, it, vi } from "vitest";
import { AppI18nProvider } from "../../i18n/i18n";
import { ContractsClientContext } from "../../contracts-client-context";
import { PlatformProvider } from "../../platform";
import * as fileSelections from "../../state/actions/add-composer-file-selection";
import { workspaceKeys } from "../../state/data/workspace";
import { fileQueryKey } from "../../state/data/files";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "../../test/memory/workspaces";
import { emptyFilesHandlers } from "../../test/memory/files";
import "../../i18n/i18n-instance";
import { createStubPlatform } from "../../test/stub-platform";
import { WorkspaceFilesView } from "./workspace-files-view";
import userEvent from "@testing-library/user-event";
import ReactMarkdown from "react-markdown";

// Count parser calls while still rendering real Markdown and GFM.
vi.mock("react-markdown", { spy: true });

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return { ...createWorkspaceMemory() };
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    ...workspaceHandlers(state),
    ...emptyFilesHandlers(),
  };
}

/** Wraps Files views so explorer rows can read location actions. */
function withFilesProviders(
  client: ReturnType<typeof createTestClient>,
  queryClient: QueryClient,
  platform = createStubPlatform(),
) {
  return ({ children }: { children: ReactNode }) =>
    createElement(
      QueryClientProvider,
      { client: queryClient },
      createElement(
        ContractsClientContext.Provider,
        { value: client },
        createElement(
          AppI18nProvider,
          null,
          createElement(PlatformProvider, { adapter: platform, children }),
        ),
      ),
    );
}

/** Renders Files with a chat-driven path that the workspace cannot resolve. */
function renderMissingFile() {
  const clientHandlers: TestHandlers =
    createFixtureHandlers(createFixtureState());
  const client = createTestClient(clientHandlers);
  clientHandlers.readWorkspaceFile = async () => {
    throw new RemoteContractError(
      {
        code: "file_system_path_not_found",
        params: {},
        requestId: "eb093a72-6961-4e9f-966a-3d5187958476",
      },
      null,
    );
  };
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
        createElement(
          AppI18nProvider,
          null,
          createElement(PlatformProvider, {
            adapter: createStubPlatform(),
            children,
          }),
        ),
      ),
    );
  return render(
    <WorkspaceFilesView
      projectId="project-1"
      taskId="f06fdb43-1297-4ba3-9143-a7a95ee85b0b"
      hideHeader
      fileRequest={{ path: "crates/acp/src/lib.rs", requestId: 1 }}
    />,
    { wrapper },
  );
}

describe("WorkspaceFilesView missing files", () => {
  it("shows the localized missing-path copy instead of the raw transport error", async () => {
    renderMissingFile();

    expect(
      await screen.findAllByText(
        /所选路径不存在|The selected path was not found/,
      ),
    ).not.toHaveLength(0);
    expect(screen.queryByText(/Remote Ora request failed/)).toBeNull();
  });
});

/** Renders Files with a readable chat-driven path and an optional line target. */
function renderRequestedFile(
  path: string,
  line?: number,
  endLine?: number,
  cachedRoot?: string,
  content = 'fn main() {\n    println!("hi");\n}\n',
  onCaughtError?: (error: unknown) => void,
) {
  const clientHandlers: TestHandlers =
    createFixtureHandlers(createFixtureState());
  const client = createTestClient(clientHandlers);
  const readWorkspaceFile = vi.fn(async (request: { path: string }) => ({
    path: request.path,
    content,
    version: "test",
    sizeBytes: new TextEncoder().encode(content).byteLength,
  }));
  clientHandlers.readWorkspaceFile = readWorkspaceFile;
  clientHandlers.getTaskWorkspace = async () => ({
    workspace: { rootPath: cachedRoot ?? "C:/repo", branchName: "task/task-1" },
  });
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: 0 } },
  });
  if (cachedRoot)
    queryClient.setQueryData(workspaceKeys.taskWorkspace("task-1"), {
      rootPath: cachedRoot,
      branchName: "task/task-1",
    });
  const wrapper = ({ children }: { children: ReactNode }) =>
    createElement(
      QueryClientProvider,
      { client: queryClient },
      createElement(
        ContractsClientContext.Provider,
        { value: client },
        createElement(
          AppI18nProvider,
          null,
          createElement(PlatformProvider, {
            adapter: createStubPlatform(),
            children,
          }),
        ),
      ),
    );
  const view = render(
    <WorkspaceFilesView
      projectId="project-1"
      taskId="task-1"
      hideHeader
      fileRequest={{
        path,
        requestId: 1,
        line,
        column: line === undefined ? undefined : 1,
        endLine,
      }}
    />,
    { wrapper, onCaughtError },
  );
  return { ...view, readWorkspaceFile, queryClient };
}

describe("WorkspaceFilesView file requests", () => {
  it("isolates a renderer crash, keeps source navigation and recovers after a fresh read", async () => {
    const parse = vi.mocked(ReactMarkdown);
    const caught = vi.fn();
    const path = "broken.md";
    const failure = new Error("test Markdown render failure");
    await parse.withImplementation(
      () => {
        throw failure;
      },
      async () => {
        const { container, queryClient, rerender } = renderRequestedFile(
          path,
          undefined,
          undefined,
          undefined,
          "# Broken\nbody",
          caught,
        );
        expect(
          await screen.findByText(/无法预览此文档|Could not preview/),
        ).toBeInTheDocument();
        expect(caught.mock.calls[0][0]).toBe(failure);
        expect(
          container.querySelector('[data-line-number="1"]'),
        ).toHaveTextContent("# Broken");
        expect(
          screen.queryByRole("button", { name: /预览|^Preview$/ }),
        ).toBeNull();
        parse.mockClear();
        fireEvent.change(
          screen.getByRole("textbox", { name: /筛选文件|Filter files/i }),
          { target: { value: "b" } },
        );
        expect(parse).not.toHaveBeenCalled();
        rerender(
          <WorkspaceFilesView
            projectId="project-1"
            taskId="task-1"
            hideHeader
            fileRequest={{ path, line: 2, requestId: 2 }}
          />,
        );
        await waitFor(() =>
          expect(
            container.querySelector('[aria-current="location"]'),
          ).toHaveTextContent("body"),
        );
        expect(parse).not.toHaveBeenCalled();
        expect(container.querySelector(".shiki-token")).toBeNull();
        act(() =>
          queryClient.setQueryData(
            fileQueryKey({ kind: "task", taskId: "task-1" }, path),
            { path, content: "# Fixed", version: "2", sizeBytes: 7 },
          ),
        );
        await screen.findByRole("button", { name: /预览|^Preview$/ });
      },
    );
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: /预览|^Preview$/ }));
    expect(
      await screen.findByRole("heading", { name: "Fixed" }),
    ).toBeInTheDocument();
  });

  it("reparses changed content at the same path and keeps Markdown in fenced code literal", async () => {
    const { queryClient, container } = renderRequestedFile(
      "same.md",
      undefined,
      undefined,
      undefined,
      "# Before",
    );
    await screen.findByRole("heading", { name: "Before" });
    const content = "# After\n\n~~~text\n" + "> ".repeat(150) + "literal\n~~~";
    act(() =>
      queryClient.setQueryData(
        fileQueryKey({ kind: "task", taskId: "task-1" }, "same.md"),
        { path: "same.md", content, version: "2", sizeBytes: content.length },
      ),
    );
    expect(
      await screen.findByRole("heading", { name: "After" }),
    ).toBeInTheDocument();
    expect(container.querySelector(".markdown-code-block")).toHaveTextContent(
      "literal",
    );
  });

  it("keeps YAML metadata literal and skips Markdown parsing while filtering files", async () => {
    const parse = vi.mocked(ReactMarkdown);
    parse.mockClear();
    const { container } = renderRequestedFile(
      ".env.md",
      undefined,
      undefined,
      undefined,
      "---\r\nname: **sample**\r\n---\r\n# Guide",
    );
    await screen.findByRole("heading", { name: "Guide" });
    expect(container.querySelector("pre")).toHaveTextContent(
      "name: **sample**",
    );
    expect(screen.getAllByRole("heading")).toHaveLength(1);
    expect(parse).toHaveBeenCalled();
    parse.mockClear();
    const filter = screen.getByRole("textbox", {
      name: /筛选文件|Filter files/i,
    });
    for (const value of ["t", "te", "tes", "test"]) {
      fireEvent.change(filter, { target: { value } });
      expect(filter).toHaveValue(value);
    }
    expect(parse).not.toHaveBeenCalled();
  });

  it.each<[string, string, boolean?]>([
    ["# Guide\n\nRegular text\nStatus: **ready**", "ready"],
    ["Note: **important**", "important"],
    ["Status: **ready**", "ready"],
    ["title: Sample\n\nOrdinary **body**", "body"],
    ["# Guide\nStatus: **ready**", "ready"],
    ["name: **unclosed**", "unclosed", false],
  ])(
    "keeps Markdown between separators: %s",
    async (body, bold, closed = true) => {
      const { container } = renderRequestedFile(
        "doc.md",
        undefined,
        undefined,
        undefined,
        "---\n" + body + (closed ? "\n---" : "") + "\n\n# End",
      );
      await screen.findByRole("heading", { name: "End" });
      expect(container.querySelector("pre")).toBeNull();
      expect(container.querySelector("strong")).toHaveTextContent(bold);
      if (body.startsWith("# Guide"))
        expect(
          screen.getByRole("heading", { name: "Guide" }),
        ).toBeInTheDocument();
    },
  );

  it.each([
    "name: example\ndescription: |\n  First line\n  second line\ntags:\n  - one\n  - two",
    "title: **literal**\ncustom-key: 42",
    "name: <script>bad()</script>\nmetadata:\n  author: user",
    "# field comment\nname: tool\n# optional field\ndescription: Example",
    "version: 1.2.3",
    "status: implemented",
  ])("keeps structured front matter inert: %s", async (header) => {
    const { container } = renderRequestedFile(
      "SKILL.md",
      undefined,
      undefined,
      undefined,
      "\uFEFF---\n" + header + "\n---\n# Body",
    );
    await screen.findByRole("heading", { name: "Body" });
    expect(container.querySelector("pre")?.textContent).toContain(header);
    expect(container.querySelector("script,strong")).toBeNull();
  });

  it("resets source mode on a new document and keeps unknown extensions literal", async () => {
    const user = userEvent.setup();
    const { rerender, container } = renderRequestedFile(
      "first.md",
      undefined,
      undefined,
      undefined,
      "# Guide",
    );
    const open = (path: string, requestId: number) =>
      rerender(
        <WorkspaceFilesView
          projectId="project-1"
          taskId="task-1"
          hideHeader
          fileRequest={{ path, requestId }}
        />,
      );
    await user.click(
      await screen.findByRole("button", { name: /查看源码|View source/ }),
    );
    open("next.mdx", 2);
    expect(
      await screen.findByRole("heading", { name: "Guide" }),
    ).toBeInTheDocument();
    open("sample.unknown-suffix", 3);
    await screen.findByText("# Guide");
    expect(
      container.querySelector("mark,.shiki-token,.markdown-code-block"),
    ).toBeNull();
    expect(screen.queryByRole("heading", { name: "Guide" })).toBeNull();
  });

  it("renders safe GFM and highlighted fences, then toggles source without another read", async () => {
    const user = userEvent.setup();
    const content = [
      "# Guide",
      "",
      "|A|B|",
      "|---|---|",
      "|1|2|",
      "",
      "[site](https://example.org) ![diagram](https://example.org/image.png)",
      "<script>alert(1)</script>",
      "",
      "```python",
      "print(42)",
      "```",
    ].join("\n");
    const { container, readWorkspaceFile } = renderRequestedFile(
      "README.MARKDOWN",
      undefined,
      undefined,
      undefined,
      content,
    );
    expect(
      await screen.findByRole("heading", { name: "Guide" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("table")).toHaveTextContent("12");
    expect(screen.getByText("diagram")).toBeInTheDocument();
    expect(container.querySelector("a[href],img,script")).toBeNull();
    await waitFor(
      () =>
        expect(
          container.querySelector(".markdown-code-block .shiki-token"),
        ).not.toBeNull(),
      { timeout: 5000 },
    );
    await user.click(
      screen.getByRole("button", { name: /查看源码|View source/ }),
    );
    expect(container.querySelector('[data-line-number="1"]')).toHaveTextContent(
      "# Guide",
    );
    await user.click(screen.getByRole("button", { name: /预览|^Preview$/ }));
    expect(screen.getByRole("heading", { name: "Guide" })).toBeInTheDocument();
    expect(readWorkspaceFile).toHaveBeenCalledTimes(1);
  });

  it("keeps cited Markdown in source until preview is requested", async () => {
    const user = userEvent.setup();
    const { container } = renderRequestedFile(
      "README.md",
      1,
      2,
      undefined,
      "# Title\nbody\nend",
    );
    await screen.findByText("README.md:1-2");
    await waitFor(() =>
      expect(
        container.querySelectorAll("[data-cited-range=true]"),
      ).toHaveLength(2),
    );
    fireEvent.mouseDown(container.querySelector('[data-line-number="3"]')!);
    expect(screen.getByText("README.md")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /预览|^Preview$/ }));
    expect(screen.getByRole("heading", { name: "Title" })).toBeInTheDocument();
  });

  it.each([
    ["many short rows", "- row\r\n".repeat(1500)],
    ["one long paragraph", "a".repeat(100001)],
    ["a deeply nested quote", "> ".repeat(100) + "end"],
    ["a nested list", "- ".repeat(100) + "end"],
    ["mixed containers", "1. > ".repeat(50) + "end"],
    ["dense emphasis", "*a **b ".repeat(600) + "end"],
  ])(
    "falls back to source for Markdown with %s below the byte limit",
    async (_, content) => {
      const { container } = renderRequestedFile(
        "generated.md",
        undefined,
        undefined,
        undefined,
        content,
      );
      expect(
        await screen.findByText(/文档较长|Showing source/),
      ).toBeInTheDocument();
      expect(container.querySelector(".workspace-file-viewer")).not.toBeNull();
      if (!content.includes("\n"))
        expect(
          container.querySelector('[data-line-number="1"]')?.textContent,
        ).toContain(content);
      expect(
        screen.queryByRole("button", { name: /查看源码|View source/ }),
      ).toBeNull();
    },
  );

  it("preserves the plain text size guard for multibyte Markdown", async () => {
    const { container } = renderRequestedFile(
      "large.md",
      undefined,
      undefined,
      undefined,
      "# " + "文".repeat(175000),
    );
    await waitFor(() =>
      expect(
        container.querySelector("[data-large-file-notice]"),
      ).not.toBeNull(),
    );
    expect(
      screen.queryByRole("button", { name: /查看源码|View source/ }),
    ).toBeNull();
  });

  it.each(["repo/src/main.rs", "/repo/repo/src/main.rs"])(
    "keeps a checkout-named subdirectory for %s with a cached root",
    async (path) => {
      const { readWorkspaceFile } = renderRequestedFile(path, 1, 3, "/repo");
      await waitFor(() => expect(readWorkspaceFile).toHaveBeenCalled());
      expect(
        readWorkspaceFile.mock.calls.map(([request]) => request.path),
      ).toEqual(["repo/src/main.rs"]);
      expect(
        await screen.findByText("repo/src/main.rs:1-3"),
      ).toBeInTheDocument();
    },
  );
  it("reads the requested path and passes the line to the viewer", async () => {
    const { container, readWorkspaceFile } = renderRequestedFile(
      "src/main.rs",
      2,
    );

    expect(await screen.findByText("src/main.rs:2:1")).toBeInTheDocument();
    expect(readWorkspaceFile).toHaveBeenCalledWith(
      {
        taskId: "task-1",
        path: "src/main.rs",
      },
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
    await waitFor(() => {
      expect(container.querySelector('[data-line-number="2"]')).toHaveAttribute(
        "aria-current",
        "location",
      );
    });
  });

  it("highlights a cited line range and labels the path with start-end", async () => {
    const { container } = renderRequestedFile("src/main.rs", 1, 3);

    expect(await screen.findByText("src/main.rs:1-3")).toBeInTheDocument();
    await waitFor(() => {
      expect(
        container.querySelectorAll("[data-cited-range='true']"),
      ).toHaveLength(3);
    });
    expect(container.querySelector('[data-line-number="1"]')).toHaveAttribute(
      "aria-current",
      "location",
    );
  });

  it("clears the path range label when the cited highlight is dismissed", async () => {
    const { container } = renderRequestedFile("src/main.rs", 1, 3);

    expect(await screen.findByText("src/main.rs:1-3")).toBeInTheDocument();
    await waitFor(() => {
      expect(container.querySelector('[data-line-number="4"]')).not.toBeNull();
    });
    fireEvent.mouseDown(container.querySelector('[data-line-number="4"]')!, {
      button: 0,
    });

    expect(screen.queryByText("src/main.rs:1-3")).toBeNull();
    expect(screen.getByText("src/main.rs")).toBeInTheDocument();
    expect(
      container.querySelectorAll("[data-cited-range='true']"),
    ).toHaveLength(0);
  });

  it("refetches on a new chat request so a deleted file is not shown from cache", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    let missing = false;
    clientHandlers.readWorkspaceFile = async (request: { path: string }) => {
      if (missing) {
        throw new RemoteContractError(
          {
            code: "file_system_path_not_found",
            params: {},
            requestId: "eb093a72-6961-4e9f-966a-3d5187958476",
          },
          null,
        );
      }
      return {
        path: request.path,
        content: "fn main() {}\n",
        version: "test",
        sizeBytes: 12,
      };
    };
    clientHandlers.getTaskWorkspace = async () => ({
      workspace: { rootPath: "C:/repo", branchName: "task/task-1" },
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
          createElement(
            AppI18nProvider,
            null,
            createElement(PlatformProvider, {
              adapter: createStubPlatform(),
              children,
            }),
          ),
        ),
      );
    const { rerender } = render(
      <WorkspaceFilesView
        projectId="project-1"
        taskId="task-1"
        hideHeader
        fileRequest={{ path: "src/main.rs", requestId: 1 }}
      />,
      { wrapper },
    );
    expect(await screen.findByText("src/main.rs")).toBeInTheDocument();
    expect(document.body.textContent).toMatch(/fn\s*main/);

    missing = true;
    rerender(
      <WorkspaceFilesView
        projectId="project-1"
        taskId="task-1"
        hideHeader
        fileRequest={{ path: "src/main.rs", requestId: 2 }}
      />,
    );
    expect(
      await screen.findAllByText(
        /所选路径不存在|The selected path was not found/,
      ),
    ).not.toHaveLength(0);
    expect(document.body.textContent).not.toMatch(/fn\s*main/);
  });
});

describe("WorkspaceFilesView directory requests", () => {
  it.each(["directoryRequest", "artifactRequest"] as const)(
    "keeps the checkout-named folder in a relative %s",
    async (request) => {
      const handlers = createFixtureHandlers(createFixtureState());
      const queryClient = new QueryClient({
        defaultOptions: { queries: { retry: false, staleTime: Infinity } },
      });
      queryClient.setQueryData(workspaceKeys.taskWorkspace("task-1"), {
        rootPath: "/repo",
        branchName: "task/task-1",
      });
      handlers.listWorkspaceDirectory = async ({ path = "" }) => ({
        path,
        entries:
          path === "repo/docs"
            ? []
            : [
                {
                  name: path ? "docs" : "repo",
                  path: path ? "repo/docs" : "repo",
                  kind: "directory" as const,
                  isSymbolicLink: false,
                },
              ],
      });
      const wrapper = withFilesProviders(
        createTestClient(handlers),
        queryClient,
      );
      render(
        <WorkspaceFilesView
          projectId="project-1"
          taskId="task-1"
          hideHeader
          {...{ [request]: { path: "repo/docs", requestId: 1 } }}
        />,
        { wrapper },
      );
      const directory = await screen.findByRole("button", { name: /docs/ });
      await waitFor(() =>
        expect(directory).toHaveAttribute("aria-current", "page"),
      );
    },
  );

  it("expands and selects an absolute directory without reading it as a file", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    const readWorkspaceFile = vi.fn(clientHandlers.readWorkspaceFile!);
    clientHandlers.readWorkspaceFile = readWorkspaceFile;
    clientHandlers.listWorkspaceDirectory = vi.fn(async (request) => ({
      path: request.path ?? "",
      entries:
        request.path === undefined || request.path === ""
          ? [
              {
                name: "docs",
                path: "docs",
                kind: "directory" as const,
                isSymbolicLink: false,
              },
            ]
          : [],
    }));
    clientHandlers.getTaskWorkspace = async () => ({
      workspace: { rootPath: "C:/repo", branchName: "task/task-1" },
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });

    render(
      <QueryClientProvider client={queryClient}>
        <ContractsClientContext.Provider value={client}>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <WorkspaceFilesView
                projectId="project-1"
                taskId="task-1"
                hideHeader
                directoryRequest={{ path: "C:/repo/docs", requestId: 1 }}
              />
            </PlatformProvider>
          </AppI18nProvider>
        </ContractsClientContext.Provider>
      </QueryClientProvider>,
    );

    const directory = await screen.findByRole("button", { name: /docs/ });
    expect(directory).toHaveClass("border-primary");
    expect(readWorkspaceFile).not.toHaveBeenCalled();
  });
});

describe("WorkspaceFilesView artifact requests", () => {
  it("resolves unknown entries through the parent directory before navigating", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    const readWorkspaceFile = vi.fn(async (request: { path: string }) => ({
      path: request.path,
      content: "#!/bin/sh\n",
      version: "test",
      sizeBytes: 10,
    }));
    clientHandlers.readWorkspaceFile = readWorkspaceFile;
    clientHandlers.listWorkspaceDirectory = vi.fn(async (request) => ({
      path: request.path ?? "",
      entries: [
        {
          name: "install",
          path: "install",
          kind: "file" as const,
          isSymbolicLink: false,
        },
        {
          name: "cli",
          path: "cli",
          kind: "directory" as const,
          isSymbolicLink: false,
        },
      ],
    }));
    clientHandlers.getTaskWorkspace = async () => ({
      workspace: { rootPath: "C:/repo", branchName: "task/task-1" },
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    const view = render(
      <QueryClientProvider client={queryClient}>
        <ContractsClientContext.Provider value={client}>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <WorkspaceFilesView
                projectId="project-1"
                taskId="task-1"
                hideHeader
                artifactRequest={{ path: "install", requestId: 1 }}
              />
            </PlatformProvider>
          </AppI18nProvider>
        </ContractsClientContext.Provider>
      </QueryClientProvider>,
    );

    await waitFor(() => {
      expect(readWorkspaceFile).toHaveBeenCalledWith(
        { taskId: "task-1", path: "install" },
        expect.objectContaining({ signal: expect.any(AbortSignal) }),
      );
    });

    view.rerender(
      <QueryClientProvider client={queryClient}>
        <ContractsClientContext.Provider value={client}>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <WorkspaceFilesView
                projectId="project-1"
                taskId="task-1"
                hideHeader
                artifactRequest={{ path: "cli", requestId: 2 }}
              />
            </PlatformProvider>
          </AppI18nProvider>
        </ContractsClientContext.Provider>
      </QueryClientProvider>,
    );

    const directory = await screen.findByRole("button", { name: /cli/ });
    await waitFor(() => {
      expect(directory).toHaveAttribute("aria-current", "page");
    });
    expect(readWorkspaceFile).not.toHaveBeenCalledWith(
      { taskId: "task-1", path: "cli" },
      expect.anything(),
    );
  });

  it("does not let an older artifact lookup overwrite a newer file request", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    let resolveDirectory!: (value: {
      path: string;
      entries: Array<{
        name: string;
        path: string;
        kind: "directory";
        isSymbolicLink: boolean;
      }>;
    }) => void;
    clientHandlers.listWorkspaceDirectory = vi.fn(
      () =>
        new Promise<ListWorkspaceDirectoryResponse>((resolve) => {
          resolveDirectory = resolve;
        }),
    );
    clientHandlers.readWorkspaceFile = vi.fn(async (request) => ({
      path: request.path,
      content: "readme",
      version: "test",
      sizeBytes: 6,
    }));
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    const renderView = (requests: {
      artifactRequest?: { path: string; requestId: number };
      fileRequest?: { path: string; requestId: number };
    }) => (
      <QueryClientProvider client={queryClient}>
        <ContractsClientContext.Provider value={client}>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <WorkspaceFilesView
                projectId="project-1"
                taskId="task-1"
                hideHeader
                {...requests}
              />
            </PlatformProvider>
          </AppI18nProvider>
        </ContractsClientContext.Provider>
      </QueryClientProvider>
    );
    const view = render(
      renderView({ artifactRequest: { path: "cli", requestId: 1 } }),
    );
    view.rerender(
      renderView({ fileRequest: { path: "README.md", requestId: 1 } }),
    );
    await act(async () => {
      resolveDirectory({
        path: "",
        entries: [
          {
            name: "cli",
            path: "cli",
            kind: "directory",
            isSymbolicLink: false,
          },
        ],
      });
    });

    expect(await screen.findByText("README.md")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "cli", current: "page" }),
    ).toBeNull();
  });

  it("shows a localized missing message when the parent has no matching entry", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    clientHandlers.listWorkspaceDirectory = vi.fn(async () => ({
      path: "",
      entries: [],
    }));
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <QueryClientProvider client={queryClient}>
        <ContractsClientContext.Provider value={client}>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <WorkspaceFilesView
                projectId="project-1"
                taskId="task-1"
                hideHeader
                artifactRequest={{ path: "missing", requestId: 1 }}
              />
            </PlatformProvider>
          </AppI18nProvider>
        </ContractsClientContext.Provider>
      </QueryClientProvider>,
    );
    expect(
      await screen.findByText(/所选路径不存在|The selected path was not found/),
    ).toBeInTheDocument();
  });

  it("shows the parent directory query error instead of staying in loading", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    clientHandlers.listWorkspaceDirectory = vi.fn(async () => {
      throw new RemoteContractError(
        {
          code: "file_system_path_not_found",
          params: {},
          requestId: "artifact-parent",
        },
        null,
      );
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <QueryClientProvider client={queryClient}>
        <ContractsClientContext.Provider value={client}>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <WorkspaceFilesView
                projectId="project-1"
                taskId="task-1"
                hideHeader
                artifactRequest={{ path: "broken", requestId: 1 }}
              />
            </PlatformProvider>
          </AppI18nProvider>
        </ContractsClientContext.Provider>
      </QueryClientProvider>,
    );
    expect(
      await screen.findAllByText(
        /所选路径不存在|The selected path was not found/,
      ),
    ).not.toHaveLength(0);
    expect(screen.queryByText(/加载中|Loading/)).toBeNull();
  });
});

describe("WorkspaceFilesView project scope", () => {
  it("reads from the project checkout when no task is selected", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    const readProjectFile = vi.fn(async (request: { path: string }) => ({
      path: request.path,
      content: "# Project\n",
      version: "test",
      sizeBytes: 10,
    }));
    clientHandlers.readProjectFile = readProjectFile;
    clientHandlers.listProjects = async () => ({
      projects: [{ id: "project-1", name: "Ora" }],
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
          createElement(
            AppI18nProvider,
            null,
            createElement(PlatformProvider, {
              adapter: createStubPlatform(),
              children,
            }),
          ),
        ),
      );

    render(
      <WorkspaceFilesView
        projectId="project-1"
        hideHeader
        fileRequest={{ path: "README.md", requestId: 1 }}
      />,
      { wrapper },
    );

    expect(await screen.findByText("README.md")).toBeInTheDocument();
    expect(readProjectFile).toHaveBeenCalledWith(
      { projectId: "project-1", path: "README.md" },
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
  });

  it("resolves an unknown project artifact without calling task APIs", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    const listProjectDirectory = vi.fn(async () => ({
      path: "",
      entries: [
        {
          name: "install",
          path: "install",
          kind: "file" as const,
          isSymbolicLink: false,
        },
      ],
    }));
    const readProjectFile = vi.fn(async (request: { path: string }) => ({
      path: request.path,
      content: "project install",
      version: "test",
      sizeBytes: 15,
    }));
    clientHandlers.listProjectDirectory = listProjectDirectory;
    clientHandlers.readProjectFile = readProjectFile;
    clientHandlers.listWorkspaceDirectory = vi.fn();
    clientHandlers.readWorkspaceFile = vi.fn();
    clientHandlers.listProjects = async () => ({
      projects: [{ id: "project-1", name: "Ora", rootPath: "C:/repo" }],
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <QueryClientProvider client={queryClient}>
        <ContractsClientContext.Provider value={client}>
          <AppI18nProvider>
            <PlatformProvider adapter={createStubPlatform()}>
              <WorkspaceFilesView
                projectId="project-1"
                hideHeader
                artifactRequest={{ path: "install", requestId: 1 }}
              />
            </PlatformProvider>
          </AppI18nProvider>
        </ContractsClientContext.Provider>
      </QueryClientProvider>,
    );
    await waitFor(() => {
      expect(readProjectFile).toHaveBeenCalledWith(
        { projectId: "project-1", path: "install" },
        expect.objectContaining({ signal: expect.any(AbortSignal) }),
      );
    });
    expect(listProjectDirectory).toHaveBeenCalled();
    expect(clientHandlers.listWorkspaceDirectory).not.toHaveBeenCalled();
    expect(clientHandlers.readWorkspaceFile).not.toHaveBeenCalled();
  });

  it("opens a project watch stream when no task is selected", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    const watchProject = vi.fn(() =>
      (async function* () {
        yield* [];
      })(),
    );
    clientHandlers.watchProject = watchProject;
    clientHandlers.listProjects = async () => ({
      projects: [{ id: "project-1", name: "Ora" }],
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
          createElement(
            AppI18nProvider,
            null,
            createElement(PlatformProvider, {
              adapter: createStubPlatform(),
              children,
            }),
          ),
        ),
      );

    render(<WorkspaceFilesView projectId="project-1" hideHeader />, {
      wrapper,
    });

    await waitFor(() => {
      expect(watchProject).toHaveBeenCalledWith(
        { projectId: "project-1" },
        expect.objectContaining({ signal: expect.any(AbortSignal) }),
      );
    });
  });

  it("waits for the project root before stripping an absolute file request", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    let resolveWorkspaces!: (value: {
      workspaces: Array<{
        id: string;
        projectId: string;
        kind: "main";
        lifecycle: "active";
        directory: { kind: "present"; git: "repository" };
      }>;
    }) => void;
    const workspacesPromise = new Promise<{
      workspaces: Array<{
        id: string;
        projectId: string;
        kind: "main";
        lifecycle: "active";
        directory: { kind: "present"; git: "repository" };
      }>;
    }>((resolve) => {
      resolveWorkspaces = resolve;
    });
    const readProjectFile = vi.fn(async (request: { path: string }) => ({
      path: request.path,
      content: "fn main() {}\n",
      version: "test",
      sizeBytes: 12,
    }));
    clientHandlers.readProjectFile = readProjectFile;
    clientHandlers.listWorkspaces = () => workspacesPromise;
    const platform = {
      ...createStubPlatform(),
      locationActions: {
        ...createStubPlatform().locationActions,
        resolveWorkspaceCwd: async () => "C:/repo",
      },
    };
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false, staleTime: 0 } },
    });
    const wrapper = withFilesProviders(client, queryClient, platform);

    render(
      <WorkspaceFilesView
        projectId="project-1"
        hideHeader
        fileRequest={{ path: "C:/repo/src/main.rs", requestId: 1 }}
      />,
      { wrapper },
    );

    expect(readProjectFile).not.toHaveBeenCalled();
    resolveWorkspaces({
      workspaces: [
        {
          id: "workspace-1",
          projectId: "project-1",
          kind: "main",
          lifecycle: "active",
          directory: { kind: "present", git: "repository" },
        },
      ],
    });
    expect(await screen.findByText("src/main.rs")).toBeInTheDocument();
    expect(readProjectFile).toHaveBeenCalledWith(
      { projectId: "project-1", path: "src/main.rs" },
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
  });

  it("defers an absolute file request when the project list query errors", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    const readProjectFile = vi.fn(async (request: { path: string }) => ({
      path: request.path,
      content: "fn main() {}\n",
      version: "test",
      sizeBytes: 12,
    }));
    clientHandlers.readProjectFile = readProjectFile;
    clientHandlers.listWorkspaces = async () => {
      throw new RemoteContractError(
        {
          code: "internal_error",
          params: {},
          requestId: "eb093a72-6961-4e9f-966a-3d5187958476",
        },
        null,
      );
    };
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
          createElement(
            AppI18nProvider,
            null,
            createElement(PlatformProvider, {
              adapter: createStubPlatform(),
              children,
            }),
          ),
        ),
      );

    render(
      <WorkspaceFilesView
        projectId="project-1"
        hideHeader
        fileRequest={{ path: "C:/repo/src/main.rs", requestId: 1 }}
      />,
      { wrapper },
    );

    // A failed project list never yields a checkout root, so the absolute path
    // must stay deferred rather than flow unstripped to readProjectFile.
    await waitFor(() => {
      expect(queryClient.getQueryState(workspaceKeys.workspaces)?.status).toBe(
        "error",
      );
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    expect(readProjectFile).not.toHaveBeenCalled();
  });
});

describe("WorkspaceFilesView explorer tree", () => {
  it.each(["modified", "rescanRequired", "reselect"] as const)(
    "reads the completed source after an incomplete first read (%s)",
    async (trigger) => {
      const user = userEvent.setup();
      const handlers = createFixtureHandlers(createFixtureState());
      const path = "main.cpp";
      let startChange!: () => void;
      const changed = new Promise<void>((resolve) => {
        startChange = resolve;
      });
      let finishFirst!: () => void;
      const first = new Promise<void>((resolve) => {
        finishFirst = resolve;
      });
      let listings = 0;
      let reads = 0;
      handlers.getTaskWorkspace = () => ({
        workspace: { rootPath: "C:/repo", branchName: "task/task-1" },
      });
      handlers.listWorkspaceDirectory = () => {
        // The second listing proves the change reached the cache while
        // the initial preview was still in flight.
        if (++listings === 2) finishFirst();
        return {
          path: "",
          entries: [{ name: path, path, kind: "file", isSymbolicLink: false }],
        };
      };
      handlers.watchWorkspace = async function* (_, options) {
        const signal = options?.signal;
        if (!signal) throw new Error("Expected a cancellable watcher");
        await changed;
        if (trigger !== "reselect")
          yield {
            changes: [
              trigger === "modified"
                ? { kind: trigger, path }
                : { kind: trigger },
            ],
          };
        await new Promise<void>((resolve) => {
          if (signal.aborted) resolve();
          else
            signal.addEventListener("abort", () => resolve(), { once: true });
        });
      };
      handlers.readWorkspaceFile = async (request) => {
        if (++reads === 1) {
          startChange();
          if (trigger !== "reselect") await first;
          throw new RemoteContractError(
            {
              code: "invalid_request",
              params: {},
              requestId: "eb093a72-6961-4e9f-966a-3d5187958476",
            },
            null,
          );
        }
        return {
          path: request.path,
          content: "// ready",
          version: "2",
          sizeBytes: 8,
        };
      };
      const queryClient = new QueryClient({
        defaultOptions: { queries: { retry: false, staleTime: Infinity } },
      });
      render(
        <WorkspaceFilesView projectId="project-1" taskId="task-1" hideHeader />,
        {
          wrapper: withFilesProviders(createTestClient(handlers), queryClient),
        },
      );
      const select = () => screen.findByRole("button", { name: /main\.cpp/ });
      await user.click(await select());
      if (trigger === "reselect") {
        await screen.findByText(/请求内容无效|The request is invalid/);
        await user.click(await select());
      }
      expect(await screen.findByText("// ready")).toBeTruthy();
      expect(reads).toBe(2);
    },
  );

  it("still opens a file for read-only viewing from a tree click", async () => {
    const user = userEvent.setup();
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    clientHandlers.listWorkspaceDirectory = async () => ({
      path: "",
      entries: [
        {
          name: "README.md",
          path: "README.md",
          kind: "file",
          isSymbolicLink: false,
        },
      ],
    });
    const readWorkspaceFile = vi.fn(async (request: { path: string }) => ({
      path: request.path,
      content: "hello",
      version: "test",
      sizeBytes: 5,
    }));
    clientHandlers.readWorkspaceFile = readWorkspaceFile;
    clientHandlers.getTaskWorkspace = async () => ({
      workspace: { rootPath: "C:/repo", branchName: "task/task-1" },
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <WorkspaceFilesView projectId="project-1" taskId="task-1" hideHeader />,
      { wrapper: withFilesProviders(client, queryClient) },
    );

    await user.click(await screen.findByRole("button", { name: /README.md/ }));
    await waitFor(() =>
      expect(readWorkspaceFile).toHaveBeenCalledWith(
        { taskId: "task-1", path: "README.md" },
        expect.objectContaining({ signal: expect.any(AbortSignal) }),
      ),
    );
    expect(await screen.findByText("hello")).toBeTruthy();
  });
});

describe("WorkspaceFilesView explorer context menu", () => {
  it.each(["file", "directory"] as const)(
    "inserts a %s path into chat from the tree without copying it",
    async (kind) => {
      const user = userEvent.setup();
      const handlers: TestHandlers =
        createFixtureHandlers(createFixtureState());
      handlers.listWorkspaceDirectory = async () => ({
        path: "",
        entries: [
          { name: "example", path: "example", kind, isSymbolicLink: false },
        ],
      });
      const client = createTestClient(handlers);
      const queryClient = new QueryClient({
        defaultOptions: { queries: { retry: false } },
      });
      const quote = vi
        .spyOn(fileSelections, "addComposerFileSelection")
        .mockReturnValue(true);
      try {
        render(
          <WorkspaceFilesView
            projectId="project-1"
            taskId="task-1"
            hideHeader
          />,
          {
            wrapper: withFilesProviders(
              client,
              queryClient,
              createStubPlatform(),
            ),
          },
        );
        const row = await screen.findByRole("button", { name: /example/ });
        await user.pointer({ keys: "[MouseRight>]", target: row });
        await user.click(
          await screen.findByRole("menuitem", {
            name: /引用到对话|Reference in Chat/,
          }),
        );
        expect(quote).toHaveBeenCalledExactlyOnceWith({
          path: "example",
          kind,
        });
      } finally {
        quote.mockRestore();
      }
    },
  );

  it("copies the absolute path and reveals the file in the host file manager", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText, readText: vi.fn() },
    });
    const open = vi.fn(async () => undefined);
    const platform = {
      ...createStubPlatform(),
      locationActions: {
        ...createStubPlatform().locationActions,
        open,
      },
    };
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    clientHandlers.listWorkspaceDirectory = async () => ({
      path: "",
      entries: [
        {
          name: "README.md",
          path: "README.md",
          kind: "file",
          isSymbolicLink: false,
        },
      ],
    });
    clientHandlers.getTaskWorkspace = async () => ({
      workspace: { rootPath: "C:/repo", branchName: "task/task-1" },
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <WorkspaceFilesView projectId="project-1" taskId="task-1" hideHeader />,
      { wrapper: withFilesProviders(client, queryClient, platform) },
    );

    const row = await screen.findByRole("button", { name: /README.md/ });
    await user.pointer({ keys: "[MouseRight>]", target: row });
    await user.click(
      await screen.findByRole("menuitem", {
        name: /^复制路径$|^Copy Path$/,
      }),
    );
    expect(writeText).toHaveBeenCalledWith("C:/repo/README.md");

    await user.pointer({ keys: "[MouseRight>]", target: row });
    await user.click(
      await screen.findByRole("menuitem", {
        name: /在资源管理器中显示|Reveal in File Manager/,
      }),
    );
    expect(open).toHaveBeenCalledWith("explorer", "C:/repo/README.md");
  });

  it("creates a new file in the parent of the right-clicked file", async () => {
    const user = userEvent.setup();
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    let entries = [
      {
        name: "README.md",
        path: "README.md",
        kind: "file" as const,
        isSymbolicLink: false,
      },
    ];
    clientHandlers.listWorkspaceDirectory = async ({ path }) => ({
      path: path ?? "",
      entries: path === undefined || path === "" ? entries : [],
    });
    const createWorkspaceEntry = vi.fn(async ({ path, kind }) => {
      const created = {
        name: path.split("/").pop() ?? path,
        path,
        kind,
        isSymbolicLink: false,
      };
      entries = [...entries, created];
      return created;
    });
    clientHandlers.createWorkspaceEntry = createWorkspaceEntry;
    clientHandlers.getTaskWorkspace = async () => ({
      workspace: { rootPath: "C:/repo", branchName: "task/task-1" },
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <WorkspaceFilesView projectId="project-1" taskId="task-1" hideHeader />,
      { wrapper: withFilesProviders(client, queryClient) },
    );

    const row = await screen.findByRole("button", { name: /README.md/ });
    await user.pointer({ keys: "[MouseRight>]", target: row });
    await user.click(
      await screen.findByRole("menuitem", { name: /^新建文件$|^New File$/ }),
    );
    const nameField = await screen.findByRole("textbox", {
      name: /新建文件|New File/,
    });
    await user.type(nameField, "notes.txt{Enter}");
    await waitFor(() =>
      expect(createWorkspaceEntry).toHaveBeenCalledWith(
        { taskId: "task-1", path: "notes.txt", kind: "file" },
        undefined,
      ),
    );
    expect(
      await screen.findByRole("button", { name: /notes.txt/ }),
    ).toBeTruthy();
  });

  it("copies a file then pastes a uniquely named sibling", async () => {
    const user = userEvent.setup();
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    let entries = [
      {
        name: "README.md",
        path: "README.md",
        kind: "file" as const,
        isSymbolicLink: false,
      },
    ];
    clientHandlers.listWorkspaceDirectory = async ({ path }) => ({
      path: path ?? "",
      entries: path === undefined || path === "" ? entries : [],
    });
    const copyWorkspaceEntry = vi.fn(async ({ from, path }) => {
      const created = {
        name: path.split("/").pop() ?? path,
        path,
        kind: "file" as const,
        isSymbolicLink: false,
      };
      entries = [...entries, created];
      expect(from).toBe("README.md");
      return created;
    });
    clientHandlers.copyWorkspaceEntry = copyWorkspaceEntry;
    clientHandlers.getTaskWorkspace = async () => ({
      workspace: { rootPath: "C:/repo", branchName: "task/task-1" },
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <WorkspaceFilesView projectId="project-1" taskId="task-1" hideHeader />,
      { wrapper: withFilesProviders(client, queryClient) },
    );

    const row = await screen.findByRole("button", { name: /README.md/ });
    await user.pointer({ keys: "[MouseRight>]", target: row });
    await user.click(
      await screen.findByRole("menuitem", { name: /^复制$|^Copy$/ }),
    );
    await user.pointer({ keys: "[MouseRight>]", target: row });
    await user.click(
      await screen.findByRole("menuitem", { name: /^粘贴$|^Paste$/ }),
    );
    await waitFor(() =>
      expect(copyWorkspaceEntry).toHaveBeenCalledWith(
        { taskId: "task-1", from: "README.md", path: "README copy.md" },
        undefined,
      ),
    );
    expect(
      await screen.findByRole("button", { name: /README copy.md/ }),
    ).toBeTruthy();
  });

  it("renames a file through the inline draft", async () => {
    const user = userEvent.setup();
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    let entries = [
      {
        name: "README.md",
        path: "README.md",
        kind: "file" as const,
        isSymbolicLink: false,
      },
    ];
    clientHandlers.listWorkspaceDirectory = async ({ path }) => ({
      path: path ?? "",
      entries: path === undefined || path === "" ? entries : [],
    });
    const moveWorkspaceEntry = vi.fn(async ({ from, path }) => {
      const created = {
        name: path.split("/").pop() ?? path,
        path,
        kind: "file" as const,
        isSymbolicLink: false,
      };
      entries = entries.map((entry) => (entry.path === from ? created : entry));
      return created;
    });
    clientHandlers.moveWorkspaceEntry = moveWorkspaceEntry;
    clientHandlers.getTaskWorkspace = async () => ({
      workspace: { rootPath: "C:/repo", branchName: "task/task-1" },
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <WorkspaceFilesView projectId="project-1" taskId="task-1" hideHeader />,
      { wrapper: withFilesProviders(client, queryClient) },
    );

    const row = await screen.findByRole("button", { name: /README.md/ });
    await user.pointer({ keys: "[MouseRight>]", target: row });
    await user.click(
      await screen.findByRole("menuitem", { name: /^重命名$|^Rename$/ }),
    );
    const nameField = await screen.findByRole("textbox", {
      name: /重命名|Rename/,
    });
    await user.clear(nameField);
    await user.type(nameField, "HELLO.md{Enter}");
    await waitFor(() =>
      expect(moveWorkspaceEntry).toHaveBeenCalledWith(
        { taskId: "task-1", from: "README.md", path: "HELLO.md" },
        undefined,
      ),
    );
    expect(
      await screen.findByRole("button", { name: /HELLO.md/ }),
    ).toBeTruthy();
  });

  it("deletes a file after confirming in the dialog", async () => {
    const user = userEvent.setup();
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    let entries = [
      {
        name: "README.md",
        path: "README.md",
        kind: "file" as const,
        isSymbolicLink: false,
      },
    ];
    clientHandlers.listWorkspaceDirectory = async ({ path }) => ({
      path: path ?? "",
      entries: path === undefined || path === "" ? entries : [],
    });
    const deleteWorkspaceEntry = vi.fn(async ({ path }) => {
      entries = entries.filter((entry) => entry.path !== path);
      return {};
    });
    clientHandlers.deleteWorkspaceEntry = deleteWorkspaceEntry;
    clientHandlers.getTaskWorkspace = async () => ({
      workspace: { rootPath: "C:/repo", branchName: "task/task-1" },
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <WorkspaceFilesView projectId="project-1" taskId="task-1" hideHeader />,
      { wrapper: withFilesProviders(client, queryClient) },
    );

    const row = await screen.findByRole("button", { name: /README.md/ });
    await user.pointer({ keys: "[MouseRight>]", target: row });
    await user.click(
      await screen.findByRole("menuitem", { name: /^删除$|^Delete$/ }),
    );
    const dialog = await screen.findByRole("alertdialog");
    await user.click(
      within(dialog).getByRole("button", { name: /^删除$|^Delete$/ }),
    );
    await waitFor(() =>
      expect(deleteWorkspaceEntry).toHaveBeenCalledWith(
        { taskId: "task-1", path: "README.md" },
        undefined,
      ),
    );
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: /README.md/ })).toBeNull(),
    );
  });
});

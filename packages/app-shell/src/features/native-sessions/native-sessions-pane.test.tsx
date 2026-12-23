import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { QueryClient } from "@tanstack/react-query";
import type {
  GetNativeTranscriptResponse,
  ListNativeSessionsResponse,
  NativeSessionSummary,
} from "@ora/contracts";
import { RemoteContractError } from "@ora/contracts";
import { createChatStore } from "@ora/chat";
import { TooltipProvider } from "@ora/ui";
import { PlatformProvider } from "../../platform";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createStubPlatform } from "../../test/stub-platform";
import { refreshNativeSessions } from "../../state/data/native-sessions";
import { NativeSessionsPane } from "./native-sessions-pane";
import { NativeSessionsSidebar } from "./native-sessions-sidebar";
import { useNativeSessionsStore } from "./native-sessions-store";
import {
  nativeTranscriptUrlTransform,
  normalizeTranscript,
  projectLabel,
  splitInjectedContext,
} from "./native-session-format";

void appI18n;

const EMPTY_USAGE = {
  inputTokens: 0,
  outputTokens: 0,
  reasoningTokens: 0,
  cacheReadTokens: 0,
  cacheWriteTokens: 0,
  costUsd: null,
};

function makeSession(
  overrides: Partial<NativeSessionSummary> = {},
): NativeSessionSummary {
  return {
    harness: "opencode",
    nativeSessionId: "ses_1",
    origin: "external",
    cwd: "D:/ora-project",
    title: "Refactor parser",
    firstPrompt: "Explain the parser",
    model: "glm-5.4",
    createdAt: new Date().toISOString(),
    updatedAt: new Date().toISOString(),
    usage: {
      ...EMPTY_USAGE,
      inputTokens: 1200,
      outputTokens: 300,
      costUsd: 0.02,
    },
    subagentCount: 0,
    messageCount: 4,
    branchCount: 1,
    statsTruncated: false,
    ...overrides,
  };
}

function makeContractError(
  code:
    | "invalid_request"
    | "native_session_not_found"
    | "native_session_unsupported_layout"
    | "native_session_store_too_large"
    | "native_session_unprocessable",
) {
  return new RemoteContractError(
    {
      code,
      params: {},
      requestId: "00000000-0000-4000-8000-000000000001",
    },
    null,
  );
}

function renderWithClient(options: {
  list: ListNativeSessionsResponse;
  transcript?: GetNativeTranscriptResponse;
  /** Replaces the default transcript handler for paging, errors, or race tests. */
  transcriptHandler?: NonNullable<TestHandlers["getNativeTranscript"]>;
  resumeCommand?: string;
  /** Replaces the default resume handler, for sequences such as succeed-then-refuse. */
  resumeHandler?: NonNullable<TestHandlers["getNativeResumeCommand"]>;
  /** Spies that observe every transcript and resume call the view makes. */
  transcriptSpy?: NonNullable<TestHandlers["getNativeTranscript"]>;
  resumeSpy?: NonNullable<TestHandlers["getNativeResumeCommand"]>;
  queryClient?: QueryClient;
}) {
  const transcriptPage: GetNativeTranscriptResponse = options.transcript ?? {
    entries: [],
    usage: EMPTY_USAGE,
    nextOffset: null,
    truncated: false,
    generation: "gen-1",
  };
  const resumeCommand = {
    command:
      options.resumeCommand ??
      "Set-Location -LiteralPath 'D:/ora-project'; opencode --session ses_1",
  };
  const handlers: TestHandlers = {
    listNativeSessions: () => Promise.resolve(options.list),
    getNativeTranscript: (request, callOptions) => {
      void options.transcriptSpy?.(request, callOptions);
      return (
        options.transcriptHandler?.(request, callOptions) ??
        Promise.resolve(transcriptPage)
      );
    },
    getNativeResumeCommand: (request, callOptions) => {
      void options.resumeSpy?.(request, callOptions);
      return (
        options.resumeHandler?.(request, callOptions) ??
        Promise.resolve(resumeCommand)
      );
    },
  };
  const client = createTestClient(handlers);
  const queryClient = options.queryClient ?? createTestQueryClient();
  const chatStore = createChatStore(client.session);
  const Wrapper = createHookWrapper(client, queryClient, chatStore);
  const platform = createStubPlatform();

  return render(
    <AppI18nProvider>
      <PlatformProvider adapter={platform}>
        <TooltipProvider>
          <Wrapper>
            <div className="flex h-[640px] w-[1000px]">
              <NativeSessionsSidebar />
              <NativeSessionsPane />
            </div>
          </Wrapper>
        </TooltipProvider>
      </PlatformProvider>
    </AppI18nProvider>,
  );
}

describe("nativeTranscriptUrlTransform security", () => {
  const imgNode = {
    type: "element",
    tagName: "img",
    properties: {},
    children: [],
  } as Parameters<typeof nativeTranscriptUrlTransform>[2];
  const anchorNode = {
    type: "element",
    tagName: "a",
    properties: {},
    children: [],
  } as Parameters<typeof nativeTranscriptUrlTransform>[2];

  it("allows data:image/* only on <img src> and blocks it on links", () => {
    expect(
      nativeTranscriptUrlTransform(
        "data:image/png;base64,AAAA",
        "src",
        imgNode,
      ),
    ).toBe("data:image/png;base64,AAAA");
    expect(
      nativeTranscriptUrlTransform(
        "data:image/png;base64,AAAA",
        "href",
        anchorNode,
      ),
    ).toBeUndefined();
    expect(
      nativeTranscriptUrlTransform(
        "data:text/html,<script>alert(1)</script>",
        "src",
        imgNode,
      ),
    ).toBeUndefined();
    expect(
      nativeTranscriptUrlTransform(
        "data:text/html,<script>alert(1)</script>",
        "href",
        anchorNode,
      ),
    ).toBeUndefined();
  });

  it("allows only http, https, and mailto on link href and blocks external img src and dangerous schemes", () => {
    expect(
      nativeTranscriptUrlTransform("https://example.com/a", "href", anchorNode),
    ).toBe("https://example.com/a");
    expect(
      nativeTranscriptUrlTransform("http://example.com/b", "href", anchorNode),
    ).toBe("http://example.com/b");
    expect(
      nativeTranscriptUrlTransform("mailto:dev@ora.space", "href", anchorNode),
    ).toBe("mailto:dev@ora.space");
    expect(
      nativeTranscriptUrlTransform("javascript:alert(1)", "href", anchorNode),
    ).toBeUndefined();
    expect(
      nativeTranscriptUrlTransform("file:///etc/passwd", "href", anchorNode),
    ).toBeUndefined();
    expect(
      nativeTranscriptUrlTransform("https://example.com/a.png", "src", imgNode),
    ).toBeUndefined();
    expect(
      nativeTranscriptUrlTransform("javascript:alert(1)", "src", imgNode),
    ).toBeUndefined();
  });
});

describe("native sessions formatting and layout", () => {
  beforeEach(async () => {
    await act(() => appI18n.changeLanguage("en-US"));
    // jsdom performs no layout; @tanstack/react-virtual reads offsetHeight for its viewport.
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(640);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(640);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(320);
    await act(() => {
      useNativeSessionsStore.setState({
        selectedKey: null,
        selectedHarnesses: [],
        selectedProject: null,
        searchQuery: "",
        showEmpty: false,
      });
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("separates agent-injected XML context blocks from user prompt text", () => {
    const raw = [
      "<available_skills>",
      "- skill-a: desc",
      "</available_skills>",
      "",
      "Count files in this repo",
    ].join("\n");
    const split = splitInjectedContext(raw);
    expect(split.injected).toHaveLength(1);
    expect(split.injected[0]?.tag).toBe("available_skills");
    expect(split.body).toBe("Count files in this repo");
  });

  it("pairs tool results across roles and extracts edit diffs", () => {
    const blocks = normalizeTranscript([
      {
        role: "assistant",
        timestamp: null,
        model: "claude-sonnet",
        subagentOf: null,
        subagentLabel: null,
        parts: [
          { kind: "thinking", text: "Checking file" },
          {
            kind: "tool_use",
            id: "t1",
            name: "Edit",
            input: {
              file_path: "src/app.ts",
              old_string: "const a = 1;",
              new_string: "const a = 2;",
            },
          },
        ],
      },
      {
        role: "user",
        timestamp: null,
        model: null,
        subagentOf: null,
        subagentLabel: null,
        parts: [
          {
            kind: "tool_result",
            toolUseId: "t1",
            text: "ok",
            isError: false,
          },
        ],
      },
      {
        role: "assistant",
        timestamp: null,
        model: "claude-sonnet",
        subagentOf: null,
        subagentLabel: null,
        parts: [{ kind: "text", text: "Updated `a` to `2`." }],
      },
    ]);
    // Pure tool_result user wrapper is absorbed; assistant rows merge into one block.
    expect(blocks).toHaveLength(1);
    const assistant = blocks[0];
    expect(assistant?.kind).toBe("assistant");
    if (assistant?.kind === "assistant") {
      expect(assistant.segments).toHaveLength(2);
      expect(assistant.segments[0]?.kind).toBe("activity");
      if (assistant.segments[0]?.kind === "activity") {
        expect(assistant.segments[0].steps).toHaveLength(2);
        const toolStep = assistant.segments[0].steps[1];
        expect(toolStep?.kind).toBe("tool");
        if (toolStep?.kind === "tool") {
          expect(toolStep.tool.diff).toEqual({
            path: "src/app.ts",
            oldText: "const a = 1;",
            newText: "const a = 2;",
          });
        }
      }
    }
  });

  it("collapses Ora worktree paths into readable short labels", () => {
    expect(
      projectLabel("C:\\Users\\me\\.ora\\worktrees\\06845553-53e2-4e96"),
    ).toBe("worktree/06845553");
    expect(projectLabel("D:\\project\\circus")).toBe("circus");
  });

  it("hides zero-message empty sessions by default, displays Pi Agent sessions, and fetches resume on demand", async () => {
    const user = userEvent.setup();
    const resumeSpy =
      vi.fn<NonNullable<TestHandlers["getNativeResumeCommand"]>>();
    renderWithClient({
      list: {
        sessions: [
          makeSession({
            harness: "pi",
            nativeSessionId: "pi_1",
            title: "Pi branch check",
            branchCount: 2,
          }),
          makeSession({
            harness: "opencode",
            nativeSessionId: "empty_1",
            title: "Empty shell",
            firstPrompt: null,
            messageCount: 0,
            usage: EMPTY_USAGE,
          }),
        ],
        harnesses: [
          {
            id: "pi",
            displayName: "Pi Agent",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
          {
            id: "claude_code",
            displayName: "Claude Code",
            sessionCount: 0,
            status: "not_installed",
            truncationReason: "none",
          },
        ],
      },
      transcript: {
        entries: [
          {
            role: "user",
            timestamp: null,
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [
              {
                kind: "text",
                text: "<available_skills>\n- hidden\n</available_skills>\n\nReal question",
              },
            ],
          },
          {
            role: "assistant",
            timestamp: null,
            model: "glm-5.4",
            subagentOf: null,
            subagentLabel: null,
            parts: [{ kind: "text", text: "Answer with **markdown**" }],
          },
        ],
        usage: {
          ...EMPTY_USAGE,
          inputTokens: 100,
          outputTokens: 20,
          costUsd: 0.01,
        },
        nextOffset: null,
        truncated: false,
        generation: "gen-1",
      },
      resumeCommand:
        "Set-Location -LiteralPath 'D:/ora-project'; pi --session pi_1",
      resumeSpy,
    });

    expect(await screen.findByText("Pi branch check")).toBeInTheDocument();
    expect(screen.queryByText("Empty shell")).toBeNull();

    await user.click(screen.getByText("Pi branch check"));

    expect(await screen.findByText("Real question")).toBeInTheDocument();
    expect(screen.getByText(/1 injected context block hidden/i)).toBeTruthy();
    expect(screen.getByText("2 branches")).toBeTruthy();
    // Selecting a session must not eagerly fetch the resume command.
    expect(resumeSpy).not.toHaveBeenCalled();

    const writeText = vi
      .spyOn(navigator.clipboard, "writeText")
      .mockResolvedValue(undefined);
    const resumeBtn = screen.getByRole("button", {
      name: /copy resume command/i,
    });
    expect(resumeBtn).toBeEnabled();
    await user.click(resumeBtn);
    await waitFor(() => {
      expect(resumeSpy).toHaveBeenCalledTimes(1);
      expect(writeText).toHaveBeenCalledWith(
        "Set-Location -LiteralPath 'D:/ora-project'; pi --session pi_1",
      );
    });
  });

  it("keeps activity groups with non-zero tool exits collapsed and avoids destructive red borders or text", async () => {
    const user = userEvent.setup();
    const { container } = renderWithClient({
      list: {
        sessions: [
          makeSession({
            harness: "pi",
            nativeSessionId: "pi_err",
            title: "Timeout history",
          }),
        ],
        harnesses: [
          {
            id: "pi",
            displayName: "Pi Agent",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      transcript: {
        entries: [
          {
            role: "assistant",
            timestamp: null,
            model: "glm-5.4",
            subagentOf: null,
            subagentLabel: null,
            parts: [
              { kind: "thinking", text: "Checking repository status" },
              {
                kind: "tool_use",
                id: "t_timeout",
                name: "bash",
                input: { command: "git status" },
              },
            ],
          },
          {
            role: "user",
            timestamp: null,
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [
              {
                kind: "tool_result",
                toolUseId: "t_timeout",
                text: "Command timed out after 60 seconds",
                isError: true,
              },
            ],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-1",
      },
    });

    await user.click(await screen.findByText("Timeout history"));
    expect(await screen.findByText(/2 steps/i)).toBeInTheDocument();

    // Activity group stays collapsed by default and uses neutral borders instead of red.
    expect(screen.queryByText("Checking repository status")).toBeNull();
    expect(container.querySelector(".border-destructive\\/70")).toBeNull();
    expect(container.querySelector(".text-destructive")).toBeNull();

    // Expanding the group and tool row still renders output in neutral text, not destructive red.
    await user.click(screen.getByText(/2 steps/i));
    await user.click(await screen.findByText("bash"));
    expect(
      await screen.findByText("Command timed out after 60 seconds"),
    ).toBeInTheDocument();
    expect(container.querySelector(".text-destructive")).toBeNull();
  });

  it("renders a spilled CodeAgentCLI tool output pointer and 2KB preview verbatim", async () => {
    const user = userEvent.setup();
    const pointer =
      "[Output too large (1.5 MB). Full output saved to: C:\\Users\\dev\\.cac\\projects\\C--Users-dev\\s1\\tool-results\\toolu_01.txt]";
    const previewHeader = "preview line one\n**not markdown**\n";
    const preview = `${pointer}\n\n${previewHeader}${"p".repeat(2048 - previewHeader.length)}`;
    renderWithClient({
      list: {
        sessions: [
          makeSession({
            harness: "codeagentcli",
            nativeSessionId: "ca-spill",
            title: "Spilled log",
          }),
        ],
        harnesses: [
          {
            id: "codeagentcli",
            displayName: "CodeAgentCLI",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      transcript: {
        entries: [
          {
            role: "assistant",
            timestamp: null,
            model: "test-model",
            subagentOf: null,
            subagentLabel: null,
            parts: [
              {
                kind: "tool_use",
                id: "t_spill",
                name: "bash",
                input: { command: "cat big.log" },
              },
            ],
          },
          {
            role: "tool",
            timestamp: null,
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [
              {
                kind: "tool_result",
                toolUseId: "t_spill",
                text: preview,
                isError: false,
              },
            ],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-1",
      },
    });

    await user.click(await screen.findByText("Spilled log"));
    await user.click(await screen.findByText(/1 step/i));
    await user.click(await screen.findByText("bash"));
    const output = await screen.findByText(
      (_content, element) =>
        element?.tagName === "PRE" && element.textContent === preview,
    );
    expect(output).toBeInTheDocument();
    // Tool output is preformatted text: Markdown markers stay literal and create no <strong>.
    expect(output.children).toHaveLength(0);
    expect(output.textContent).toContain("**not markdown**");
    expect(output.querySelector("strong")).toBeNull();
  });

  it("marks Ora-owned sessions on the list row and offers neither copy nor preview resume controls", async () => {
    const user = userEvent.setup();
    const resumeSpy =
      vi.fn<NonNullable<TestHandlers["getNativeResumeCommand"]>>();
    renderWithClient({
      list: {
        sessions: [
          makeSession({
            harness: "opencode",
            nativeSessionId: "ses_ora",
            origin: "ora",
            title: "Ora managed run",
          }),
        ],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      resumeSpy,
    });

    const rowButton = (await screen.findByText("Ora managed run")).closest(
      "button",
    );
    expect(rowButton).not.toBeNull();
    // List row itself displays the Ora origin badge before even selecting the session.
    expect(within(rowButton!).getByText("Ora")).toBeInTheDocument();

    await user.click(rowButton!);

    // The Ora badge replaces the resume control; neither copy nor preview button is rendered.
    expect(await screen.findByText("Ora session")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /copy resume command/i }),
    ).toBeNull();
    expect(
      screen.queryByRole("button", {
        name: "Preview command & switch shell",
      }),
    ).toBeNull();
    expect(resumeSpy).not.toHaveBeenCalled();
    expect(
      screen.getByText(
        /continue it in its Ora session instead of the original CLI/i,
      ),
    ).toBeInTheDocument();
  });

  it("distinguishes session-cap vs scan-budget truncation and names every affected agent without misleading search copy", async () => {
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Newest kept session" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 2000,
            status: "available",
            truncationReason: "session_cap",
          },
          {
            id: "claude_code",
            displayName: "Claude Code",
            sessionCount: 50,
            status: "available",
            truncationReason: "scan_budget",
          },
          {
            id: "pi",
            displayName: "Pi Agent",
            sessionCount: 20,
            status: "available",
            truncationReason: "scan_budget",
          },
        ],
      },
    });

    expect(await screen.findByText("Newest kept session")).toBeInTheDocument();
    const capBanner = screen.getByText(
      /OpenCode exceeded the session count limit/i,
    );
    const budgetBanner = screen.getByText(
      /Claude Code, Pi Agent exceeded the scan size budget/i,
    );
    expect(capBanner).toBeInTheDocument();
    expect(budgetBanner).toBeInTheDocument();
    // Must never claim client-side search/filter can narrow or recover dropped sessions.
    expect(capBanner.textContent).not.toMatch(/search or filter/i);
    expect(budgetBanner.textContent).not.toMatch(/search or filter/i);
  });

  it("surfaces read_failed and unsupported_layout stores in top-of-list banners without opening the filter popover", async () => {
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Healthy OpenCode run" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
          {
            id: "claude_code",
            displayName: "Claude Code",
            sessionCount: 0,
            status: "read_failed",
            truncationReason: "none",
          },
          {
            id: "pi",
            displayName: "Pi Agent",
            sessionCount: 0,
            status: "unsupported_layout",
            truncationReason: "none",
          },
          {
            id: "codex",
            displayName: "Codex",
            sessionCount: 0,
            status: "not_installed",
            truncationReason: "none",
          },
        ],
      },
    });

    expect(await screen.findByText("Healthy OpenCode run")).toBeInTheDocument();
    expect(
      screen.getByText(/Failed to read local session store for Claude Code/i),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        /Local session store layout for Pi Agent is not supported/i,
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(/Codex/)).toBeNull();
  });

  it("renders unknown harness ids dynamically in available, unsupported_layout, and read_failed states", async () => {
    const user = userEvent.setup();
    renderWithClient({
      list: {
        sessions: [
          makeSession({
            harness: "future_available",
            nativeSessionId: "future-1",
            title: "Future session",
          }),
          makeSession({
            harness: "opencode",
            nativeSessionId: "known-1",
            title: "Known OpenCode session",
          }),
        ],
        harnesses: [
          {
            id: "future_available",
            displayName: "Future Available",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
          {
            id: "future_layout",
            displayName: "Future Layout",
            sessionCount: 0,
            status: "unsupported_layout",
            truncationReason: "none",
          },
          {
            id: "future_read",
            displayName: "Future Read",
            sessionCount: 0,
            status: "read_failed",
            truncationReason: "none",
          },
        ],
      },
    });

    expect(await screen.findByText("Future session")).toBeInTheDocument();
    expect(screen.getByText("Known OpenCode session")).toBeInTheDocument();
    expect(
      screen.getByText(/Failed to read local session store for Future Read/i),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        /Local session store layout for Future Layout is not supported/i,
      ),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Agents" }));
    const availableItem = await screen.findByRole("button", {
      name: /Future Available/,
    });
    expect(within(availableItem).getByText("1")).toBeInTheDocument();
    expect(await screen.findByText("Future Layout")).toBeInTheDocument();
    expect(screen.getByText("Unsupported layout")).toBeInTheDocument();
    expect(screen.getByText("Future Read")).toBeInTheDocument();
    expect(screen.getByText("Read failed")).toBeInTheDocument();

    // The unknown available harness is filterable by its descriptor id, not a closed enum.
    await user.click(availableItem);
    await waitFor(() => {
      expect(screen.queryByText("Known OpenCode session")).toBeNull();
    });
    expect(screen.getByText("Future session")).toBeInTheDocument();

    await user.keyboard("{Escape}");
    await waitFor(() => {
      expect(screen.queryByText("Future Layout")).toBeNull();
    });
    await user.click(screen.getByText("Future session"));
    expect(await screen.findByText("Future Available")).toBeInTheDocument();
  });

  it("displays readable transcript error messages for StoreTooLarge, unprocessable, unsupported layout, and not_found", async () => {
    const user = userEvent.setup();
    const cases = [
      {
        code: "native_session_store_too_large" as const,
        expected: /exceeds the safe read limit/i,
      },
      {
        code: "native_session_unprocessable" as const,
        expected: /changed while reading or contains unparseable data/i,
      },
      {
        code: "native_session_unsupported_layout" as const,
        expected: /uses an unsupported layout/i,
      },
      {
        code: "native_session_not_found" as const,
        expected: /not found in the agent's store/i,
      },
    ];

    for (const testCase of cases) {
      await act(() => {
        useNativeSessionsStore.setState({ selectedKey: null });
      });
      const { unmount } = renderWithClient({
        list: {
          sessions: [
            makeSession({
              nativeSessionId: `ses_${testCase.code}`,
              title: `Session ${testCase.code}`,
            }),
          ],
          harnesses: [
            {
              id: "opencode",
              displayName: "OpenCode",
              sessionCount: 1,
              status: "available",
              truncationReason: "none",
            },
          ],
        },
        transcriptHandler: () =>
          Promise.reject(makeContractError(testCase.code)),
      });

      await user.click(await screen.findByText(`Session ${testCase.code}`));
      expect(await screen.findByText(testCase.expected)).toBeInTheDocument();
      expect(screen.queryByText(/internal error/i)).toBeNull();
      unmount();
    }
  });

  it("labels subagent blocks with their description while keeping duplicate descriptions in separate groups", async () => {
    const user = userEvent.setup();
    renderWithClient({
      list: {
        sessions: [
          makeSession({
            harness: "codeagentcli",
            title: "Delegated recounts",
          }),
        ],
        harnesses: [
          {
            id: "codeagentcli",
            displayName: "CodeAgentCLI",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      transcript: {
        entries: [
          {
            role: "user",
            timestamp: "2026-01-01T00:00:00Z",
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [{ kind: "text", text: "Delegate two recounts" }],
          },
          {
            role: "assistant",
            timestamp: "2026-01-01T00:00:01Z",
            model: "test-model",
            subagentOf: "agent-a",
            subagentLabel: "Recount files",
            parts: [{ kind: "text", text: "First subagent reply" }],
          },
          {
            role: "assistant",
            timestamp: "2026-01-01T00:00:03Z",
            model: "test-model",
            subagentOf: "agent-b",
            subagentLabel: "Recount files",
            parts: [{ kind: "text", text: "Second subagent reply" }],
          },
          {
            role: "assistant",
            timestamp: "2026-01-01T00:00:05Z",
            model: "test-model",
            subagentOf: "agent-c",
            subagentLabel: "agent-c",
            parts: [{ kind: "text", text: "Fallback label reply" }],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-1",
      },
    });

    await user.click(await screen.findByText("Delegated recounts"));
    expect(await screen.findByText("First subagent reply")).toBeInTheDocument();
    expect(screen.getByText("Second subagent reply")).toBeInTheDocument();
    expect(screen.getByText("Fallback label reply")).toBeInTheDocument();

    // Both duplicate descriptions render as labels, but each subagent keeps its own group.
    const badges = screen.getAllByText("Recount files");
    expect(badges).toHaveLength(2);
    expect(badges[0]).toHaveAttribute("title", "Recount files\nagent-a");
    expect(badges[1]).toHaveAttribute("title", "Recount files\nagent-b");
    expect(badges[0]).toHaveClass("min-w-0", "truncate");
    const firstGroup = badges[0]?.closest("div.ml-3");
    const secondGroup = badges[1]?.closest("div.ml-3");
    expect(firstGroup).not.toBeNull();
    expect(secondGroup).not.toBeNull();
    expect(firstGroup).not.toBe(secondGroup);

    const fallbackBadge = screen.getByText("agent-c");
    expect(fallbackBadge).toBeInTheDocument();
    // A stem label is already the stable id, so the tooltip does not repeat it.
    expect(fallbackBadge).toHaveAttribute("title", "agent-c");
    expect(fallbackBadge.closest("div.ml-3")).not.toBeNull();
    expect(screen.queryByText("agent-a")).toBeNull();
  });

  it("shows a truncation banner when the transcript only covers the tail window", async () => {
    const user = userEvent.setup();
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Huge history" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      transcript: {
        entries: [
          {
            role: "assistant",
            timestamp: null,
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [{ kind: "text", text: "Recent tail answer" }],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: true,
        generation: "gen-1",
      },
    });

    await user.click(await screen.findByText("Huge history"));
    expect(await screen.findByText("Recent tail answer")).toBeInTheDocument();
    expect(
      screen.getByText(/only the most recent messages are shown/i),
    ).toBeInTheDocument();
  });

  it("offers no resume command when ownership is unverified", async () => {
    const user = userEvent.setup();
    const resumeSpy =
      vi.fn<NonNullable<TestHandlers["getNativeResumeCommand"]>>();
    renderWithClient({
      list: {
        sessions: [
          makeSession({
            origin: "unknown",
            title: "Unverified ownership run",
          }),
        ],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      resumeSpy,
    });

    await user.click(await screen.findByText("Unverified ownership run"));

    expect(await screen.findByText("Ownership unverified")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /copy resume command/i }),
    ).toBeNull();
    expect(
      screen.queryByRole("button", {
        name: "Preview command & switch shell",
      }),
    ).toBeNull();
    expect(resumeSpy).not.toHaveBeenCalled();
    expect(
      screen.getByText(
        /ownership could not be verified, so no resume command is offered/i,
      ),
    ).toBeInTheDocument();
  });

  // Remote, reference-style, local-path and `file:` images in both the user bubble and the
  // assistant body all render as placeholders; only embedded data:image/* renders as <img>.
  const IMAGE_SPELLINGS = [
    "![remote](https://example.com/a.png)",
    "![secure](http://example.com/b.png)",
    "![by reference][shot]",
    "![local](C:/Users/me/pictures/c.png)",
    "![posix](/home/me/pictures/d.png)",
    "![file url](file:///E:/pictures/e.png)",
    "![embedded](data:image/png;base64,AAAA)",
  ];
  const IMAGE_DEFINITIONS = "[shot]: https://example.com/ref.png";

  it("never requests external markdown images and strips data: links from href", async () => {
    const user = userEvent.setup();
    const body = [
      IMAGE_DEFINITIONS,
      ...IMAGE_SPELLINGS,
      "[bad data link](data:image/png;base64,AAAA)",
      "[safe link](https://example.com/docs)",
    ].join("\n\n");
    const { container } = renderWithClient({
      list: {
        sessions: [makeSession({ title: "External image history" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      transcript: {
        entries: [
          {
            role: "user",
            timestamp: null,
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [{ kind: "text", text: body }],
          },
          {
            role: "assistant",
            timestamp: null,
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [{ kind: "text", text: body }],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-1",
      },
    });

    await user.click(await screen.findByText("External image history"));

    await waitFor(() => {
      expect(screen.getAllByText(/external image not loaded/i)).toHaveLength(
        (IMAGE_SPELLINGS.length - 1) * 2,
      );
    });
    const images = Array.from(container.querySelectorAll("img"));
    expect(images).toHaveLength(2);
    for (const image of images) {
      expect(image.getAttribute("src")).toBe("data:image/png;base64,AAAA");
    }
    // Every blocked external image placeholder keeps its original URL as its title.
    const blockedTitles = screen
      .getAllByText(/external image not loaded/i)
      .map((placeholder) => placeholder.getAttribute("title"));
    const expectedTitles = [
      "https://example.com/a.png",
      "http://example.com/b.png",
      "https://example.com/ref.png",
      "C:/Users/me/pictures/c.png",
      "/home/me/pictures/d.png",
      "file:///E:/pictures/e.png",
    ];
    expect(blockedTitles.sort()).toEqual(
      [...expectedTitles, ...expectedTitles].sort(),
    );
    // Rejected links omit `href` entirely (`href=""` would navigate to the current page);
    // permitted https links keep their destination.
    const anchors = Array.from(container.querySelectorAll("a"));
    expect(anchors.every((a) => a.getAttribute("href") !== "")).toBe(true);
    expect(
      anchors.some((a) => (a.getAttribute("href") ?? "").startsWith("data:")),
    ).toBe(false);
    expect(anchors.some((a) => !a.hasAttribute("href"))).toBe(true);
    expect(
      anchors.some(
        (a) => a.getAttribute("href") === "https://example.com/docs",
      ),
    ).toBe(true);
  });

  it("renders an embedded image part as a thumbnail that previews in place", async () => {
    const user = userEvent.setup();
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Screenshot session" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      transcript: {
        entries: [
          {
            role: "user",
            timestamp: null,
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [
              { kind: "text", text: "Look at this" },
              { kind: "image", mimeType: "image/jpeg", data: "BBBB" },
            ],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-1",
      },
    });

    await user.click(await screen.findByText("Screenshot session"));

    const thumbnail = await screen.findByRole("button", {
      name: "Image preview",
    });
    expect(thumbnail.querySelector("img")?.getAttribute("src")).toBe(
      "data:image/jpeg;base64,BBBB",
    );

    await user.click(thumbnail);
    const dialog = await screen.findByRole("dialog");
    const preview = dialog.querySelector("img");
    expect(preview?.getAttribute("src")).toBe("data:image/jpeg;base64,BBBB");
    expect(document.querySelectorAll("img")).toHaveLength(2);
    expect(screen.queryByText(/external image not loaded/i)).toBeNull();
  });

  it("loads subsequent transcript pages normally when generation matches and resets to page 1 on refresh", async () => {
    const user = userEvent.setup();
    const transcriptOffsets: number[] = [];
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Paged history" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      transcriptHandler: async (request) => {
        transcriptOffsets.push(request.offsetEntries);
        if (request.offsetEntries === 0) {
          return {
            entries: [
              {
                role: "user",
                timestamp: null,
                model: null,
                subagentOf: null,
                subagentLabel: null,
                parts: [{ kind: "text", text: "First page entry" }],
              },
            ],
            usage: EMPTY_USAGE,
            nextOffset: 1,
            truncated: false,
            generation: "gen-1",
          };
        }
        return {
          entries: [
            {
              role: "assistant",
              timestamp: null,
              model: null,
              subagentOf: null,
              subagentLabel: null,
              parts: [{ kind: "text", text: "Second page entry" }],
            },
          ],
          usage: EMPTY_USAGE,
          nextOffset: null,
          truncated: false,
          generation: "gen-1",
        };
      },
    });

    await user.click(await screen.findByText("Paged history"));
    expect(await screen.findByText("First page entry")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Load more messages" }),
    );
    expect(await screen.findByText("Second page entry")).toBeInTheDocument();
    expect(transcriptOffsets).toEqual([0, 1]);
    expect(
      screen.queryByText(/Session updated while paging/i),
    ).not.toBeInTheDocument();

    // Refresh must reset to page 1 (`offsetEntries: 0`) and never replay offset 1.
    await user.click(screen.getByRole("button", { name: "Refresh list" }));
    await waitFor(() => {
      expect(transcriptOffsets).toEqual([0, 1, 0]);
    });
    expect(screen.queryByText("Second page entry")).not.toBeInTheDocument();
  });

  it("resets transcript to page 1 and displays a drift notice when generation changes mid-pagination", async () => {
    const user = userEvent.setup();
    const transcriptOffsets: number[] = [];
    let phase: "initial" | "drifted" = "initial";

    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Live updating session" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      transcriptHandler: async (request) => {
        transcriptOffsets.push(request.offsetEntries);
        if (request.offsetEntries === 0 && phase === "initial") {
          return {
            entries: [
              {
                role: "user",
                timestamp: null,
                model: null,
                subagentOf: null,
                subagentLabel: null,
                parts: [{ kind: "text", text: "Old page 1 entry" }],
              },
            ],
            usage: EMPTY_USAGE,
            nextOffset: 1,
            truncated: false,
            generation: "gen-1",
          };
        }
        if (request.offsetEntries === 1) {
          phase = "drifted";
          return {
            entries: [
              {
                role: "assistant",
                timestamp: null,
                model: null,
                subagentOf: null,
                subagentLabel: null,
                parts: [{ kind: "text", text: "Mismatched page 2 entry" }],
              },
            ],
            usage: EMPTY_USAGE,
            nextOffset: null,
            truncated: false,
            generation: "gen-2",
          };
        }
        return {
          entries: [
            {
              role: "user",
              timestamp: null,
              model: null,
              subagentOf: null,
              subagentLabel: null,
              parts: [{ kind: "text", text: "Fresh reloaded page 1 entry" }],
            },
          ],
          usage: EMPTY_USAGE,
          nextOffset: null,
          truncated: false,
          generation: "gen-2",
        };
      },
    });

    await user.click(await screen.findByText("Live updating session"));
    expect(await screen.findByText("Old page 1 entry")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Load more messages" }),
    );

    expect(
      await screen.findByText("Fresh reloaded page 1 entry"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        /Session updated while paging; reloaded from the latest view/i,
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("Mismatched page 2 entry"),
    ).not.toBeInTheDocument();
    expect(transcriptOffsets).toEqual([0, 1, 0]);
  });

  it("does not replay the drift notice when a drifted session is reopened later", async () => {
    const user = userEvent.setup();
    let phase: "initial" | "drifted" = "initial";

    renderWithClient({
      list: {
        sessions: [
          makeSession({ title: "Live updating session" }),
          makeSession({
            nativeSessionId: "ses_other",
            title: "Other session",
          }),
        ],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 2,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      transcriptHandler: async (request) => {
        if (request.nativeSessionId === "ses_other") {
          return {
            entries: [
              {
                role: "assistant",
                timestamp: null,
                model: null,
                subagentOf: null,
                subagentLabel: null,
                parts: [{ kind: "text", text: "Other session content" }],
              },
            ],
            usage: EMPTY_USAGE,
            nextOffset: null,
            truncated: false,
            generation: "gen-other",
          };
        }
        if (request.offsetEntries === 0 && phase === "initial") {
          return {
            entries: [
              {
                role: "user",
                timestamp: null,
                model: null,
                subagentOf: null,
                subagentLabel: null,
                parts: [{ kind: "text", text: "Old page 1 entry" }],
              },
            ],
            usage: EMPTY_USAGE,
            nextOffset: 1,
            truncated: false,
            generation: "gen-1",
          };
        }
        if (request.offsetEntries === 1) {
          phase = "drifted";
          return {
            entries: [
              {
                role: "assistant",
                timestamp: null,
                model: null,
                subagentOf: null,
                subagentLabel: null,
                parts: [{ kind: "text", text: "Mismatched page 2 entry" }],
              },
            ],
            usage: EMPTY_USAGE,
            nextOffset: null,
            truncated: false,
            generation: "gen-2",
          };
        }
        return {
          entries: [
            {
              role: "user",
              timestamp: null,
              model: null,
              subagentOf: null,
              subagentLabel: null,
              parts: [{ kind: "text", text: "Fresh reloaded page 1 entry" }],
            },
          ],
          usage: EMPTY_USAGE,
          nextOffset: null,
          truncated: false,
          generation: "gen-2",
        };
      },
    });

    await user.click(await screen.findByText("Live updating session"));
    expect(await screen.findByText("Old page 1 entry")).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Load more messages" }),
    );
    expect(
      await screen.findByText("Fresh reloaded page 1 entry"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        /Session updated while paging; reloaded from the latest view/i,
      ),
    ).toBeInTheDocument();

    // Switching to another session and coming back is a fresh open of the reloaded view;
    // no drift happened on this open, so the notice must not appear again.
    await user.click(screen.getByText("Other session"));
    expect(
      await screen.findByText("Other session content"),
    ).toBeInTheDocument();
    await user.click(screen.getByText("Live updating session"));
    expect(
      await screen.findByText("Fresh reloaded page 1 entry"),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(
        /Session updated while paging; reloaded from the latest view/i,
      ),
    ).not.toBeInTheDocument();
  });

  it("evicts all shell resume caches on refresh, does not retry rejections, and disables both resume buttons", async () => {
    const user = userEvent.setup();
    let refuse = false;
    const resumeCalls: Array<{
      harness: string;
      nativeSessionId: string;
      shell: string;
    }> = [];
    const resumeHandler: NonNullable<TestHandlers["getNativeResumeCommand"]> = (
      request,
    ) => {
      resumeCalls.push(request);
      if (refuse) {
        return Promise.reject(makeContractError("invalid_request"));
      }
      return Promise.resolve({
        command:
          request.shell === "power_shell"
            ? "Set-Location -LiteralPath 'D:/ora-project' -ErrorAction Stop; opencode --session ses_1"
            : "cd -- 'D:/ora-project' && opencode --session ses_1",
      });
    };

    // Use a QueryClient with default retry (3) to verify `useNativeResumeCommand` enforces `retry: false`.
    const realRetryQueryClient = new QueryClient({
      defaultOptions: { queries: { retry: 3, retryDelay: 1 } },
    });

    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Newly Ora-owned" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      resumeHandler,
      queryClient: realRetryQueryClient,
    });

    await user.click(await screen.findByText("Newly Ora-owned"));
    const copyBtn = screen.getByRole("button", {
      name: /copy resume command/i,
    });
    const previewBtn = screen.getByRole("button", {
      name: "Preview command & switch shell",
    });
    expect(copyBtn).toBeEnabled();
    expect(previewBtn).toBeEnabled();
    expect(resumeCalls).toHaveLength(0);

    // Open preview -> fetches default shell (`posix` on stub platform), then switch to PowerShell.
    await user.click(previewBtn);
    expect(
      await screen.findByText(
        "cd -- 'D:/ora-project' && opencode --session ses_1",
      ),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "PowerShell" }));
    expect(
      await screen.findByText(
        "Set-Location -LiteralPath 'D:/ora-project' -ErrorAction Stop; opencode --session ses_1",
      ),
    ).toBeInTheDocument();
    expect(resumeCalls.map((c) => c.shell)).toEqual(["posix", "power_shell"]);

    // Close preview, flip backend to refuse, and click Refresh -> clears BOTH shell caches.
    await user.click(previewBtn);
    refuse = true;
    await user.click(screen.getByRole("button", { name: "Refresh list" }));

    // Clicking Copy fetches fresh (does not reuse stale PowerShell cache) and gets refused once (no retries!).
    await user.click(copyBtn);
    expect(
      await screen.findByText(
        /Cannot build resume command: this session may belong to Ora/i,
      ),
    ).toBeInTheDocument();
    await waitFor(() => {
      expect(copyBtn).toBeDisabled();
      expect(previewBtn).toBeDisabled();
    });
    // Exactly 1 rejection request (retry: false).
    expect(resumeCalls).toHaveLength(3);
    expect(resumeCalls[2]).toEqual({
      harness: "opencode",
      nativeSessionId: "ses_1",
      shell: "power_shell",
    });
  });

  it("evicts the inactive shell's resume cache on refresh so switching back refetches", async () => {
    const user = userEvent.setup();
    const resumeCalls: Array<{ shell: string }> = [];
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Shell cache session" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      resumeHandler: (request) => {
        resumeCalls.push({ shell: request.shell });
        const generation = resumeCalls.length <= 2 ? "old" : "new";
        return Promise.resolve({
          command:
            request.shell === "power_shell"
              ? `${generation}:power_shell`
              : `${generation}:posix`,
        });
      },
    });

    await user.click(await screen.findByText("Shell cache session"));
    const previewBtn = screen.getByRole("button", {
      name: "Preview command & switch shell",
    });
    await user.click(previewBtn);
    expect(await screen.findByText("old:posix")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "PowerShell" }));
    expect(await screen.findByText("old:power_shell")).toBeInTheDocument();
    expect(resumeCalls.map((call) => call.shell)).toEqual([
      "posix",
      "power_shell",
    ]);

    // Close the preview so both shell queries are inactive, then refresh.
    await user.click(previewBtn);
    await user.click(screen.getByRole("button", { name: "Refresh list" }));

    // The current shell is refetched on opening the preview again...
    await user.click(previewBtn);
    expect(await screen.findByText("new:power_shell")).toBeInTheDocument();
    // ...and switching back to the non-active POSIX shell refetches too instead of
    // reusing the pre-refresh cache.
    await user.click(screen.getByRole("button", { name: "Bash / Zsh" }));
    expect(await screen.findByText("new:posix")).toBeInTheDocument();
    expect(screen.queryByText("old:posix")).not.toBeInTheDocument();
    expect(resumeCalls.map((call) => call.shell)).toEqual([
      "posix",
      "power_shell",
      "power_shell",
      "posix",
    ]);
  });

  it("resets an active shell's resume cache on refresh", async () => {
    const user = userEvent.setup();
    let phase: "old" | "new" = "old";
    const resumeCalls: string[] = [];
    const queryClient = createTestQueryClient();
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Active shell cache session" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      resumeHandler: (request) => {
        resumeCalls.push(request.shell);
        return Promise.resolve({
          command: `${phase}:${request.shell}`,
        });
      },
      queryClient,
    });

    await user.click(await screen.findByText("Active shell cache session"));
    await user.click(
      screen.getByRole("button", { name: "Preview command & switch shell" }),
    );
    expect(await screen.findByText("old:posix")).toBeInTheDocument();

    // Refresh while the preview keeps the POSIX resume query active: the active cache
    // must be reset and refetched, not kept as stale data.
    phase = "new";
    await act(async () => {
      refreshNativeSessions(queryClient);
    });
    expect(await screen.findByText("new:posix")).toBeInTheDocument();
    expect(screen.queryByText("old:posix")).not.toBeInTheDocument();
    expect(resumeCalls).toEqual(["posix", "posix"]);
  });

  it("shows a readable not-found rejection reason when a session disappears before resume", async () => {
    const user = userEvent.setup();
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Vanished session" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      resumeHandler: () =>
        Promise.reject(makeContractError("native_session_not_found")),
    });

    await user.click(await screen.findByText("Vanished session"));
    const copyBtn = screen.getByRole("button", {
      name: /copy resume command/i,
    });
    const previewBtn = screen.getByRole("button", {
      name: "Preview command & switch shell",
    });
    await user.click(copyBtn);

    expect(
      await screen.findByText(/no longer in the agent's store/i),
    ).toBeInTheDocument();
    expect(copyBtn).toBeDisabled();
    expect(previewBtn).toBeDisabled();
  });

  it("keeps header stats and >= lower-bound markers consistent with session summary across harnesses", async () => {
    const user = userEvent.setup();
    renderWithClient({
      list: {
        sessions: [
          makeSession({
            harness: "opencode",
            nativeSessionId: "oc_exact",
            title: "Exact OpenCode stats",
            usage: {
              ...EMPTY_USAGE,
              inputTokens: 1200,
              outputTokens: 300,
              costUsd: 0.02,
            },
            branchCount: 1,
            statsTruncated: false,
          }),
          makeSession({
            harness: "pi",
            nativeSessionId: "pi_big",
            title: "Windowed Pi stats",
            usage: {
              ...EMPTY_USAGE,
              inputTokens: 5000,
              outputTokens: 500,
              costUsd: 0.15,
            },
            branchCount: 3,
            statsTruncated: true,
          }),
        ],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
          {
            id: "pi",
            displayName: "Pi Agent",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      // OpenCode returns empty transcript usage; Pi returns only active-branch usage.
      // Header must stay anchored to session summary stats in both cases.
      transcript: {
        entries: [
          {
            role: "assistant",
            timestamp: null,
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [{ kind: "text", text: "Loaded body" }],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-1",
      },
    });

    // List row shows >= only for statsTruncated session.
    const exactRow = (await screen.findByText("Exact OpenCode stats")).closest(
      "button",
    )!;
    const bigRow = screen.getByText("Windowed Pi stats").closest("button")!;
    expect(within(exactRow).getByText("1.5k")).toBeInTheDocument();
    expect(within(bigRow).getByText("≥5.5k")).toBeInTheDocument();

    // OpenCode header preserves summary tokens & cost even after transcript returns EMPTY_USAGE, with no >=.
    await user.click(exactRow);
    expect(await screen.findByText("Loaded body")).toBeInTheDocument();
    expect(screen.getByText(/1\.5k tokens/)).toBeInTheDocument();
    expect(screen.getByText(/\$0\.02/)).toBeInTheDocument();
    expect(screen.queryByText(/≥1\.5k/)).toBeNull();

    // Windowed Pi header uses session summary with >= on tokens, cost, and branches.
    await user.click(bigRow);
    expect(await screen.findByText(/≥5\.5k tokens/)).toBeInTheDocument();
    expect(screen.getByText(/≥\$0\.15/)).toBeInTheDocument();
    expect(screen.getByText(/≥3 branches/)).toBeInTheDocument();
  });

  it("prevents cross-contamination when rapidly switching sessions while requests are in flight", async () => {
    const user = userEvent.setup();
    let resolveA!: (value: GetNativeTranscriptResponse) => void;
    let resolveB!: (value: GetNativeTranscriptResponse) => void;

    renderWithClient({
      list: {
        sessions: [
          makeSession({
            harness: "claude_code",
            nativeSessionId: "ses_a",
            title: "Session Alpha",
          }),
          makeSession({
            harness: "claude_code",
            nativeSessionId: "ses_b",
            title: "Session Beta",
          }),
        ],
        harnesses: [
          {
            id: "claude_code",
            displayName: "Claude Code",
            sessionCount: 2,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      transcriptHandler: (request) =>
        new Promise<GetNativeTranscriptResponse>((resolve) => {
          if (request.nativeSessionId === "ses_a") resolveA = resolve;
          else resolveB = resolve;
        }),
    });

    await user.click(await screen.findByText("Session Alpha"));
    await user.click(screen.getByText("Session Beta"));

    // Resolve Beta first, then resolve Alpha late.
    await act(async () => {
      resolveB({
        entries: [
          {
            role: "assistant",
            timestamp: null,
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [{ kind: "text", text: "Beta transcript content" }],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-b",
      });
    });
    expect(
      await screen.findByText("Beta transcript content"),
    ).toBeInTheDocument();

    await act(async () => {
      resolveA({
        entries: [
          {
            role: "assistant",
            timestamp: null,
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [{ kind: "text", text: "Alpha transcript content" }],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-a",
      });
    });

    // Detail pane must keep Beta and never leak Alpha's late response.
    expect(screen.getByText("Beta transcript content")).toBeInTheDocument();
    expect(screen.queryByText("Alpha transcript content")).toBeNull();
  });

  it("keeps resume commands scoped to the selected session when switching rapidly", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    let resolveAlpha!: (value: { command: string }) => void;
    let resolveBeta!: (value: { command: string }) => void;
    const calls: Array<{ nativeSessionId: string; shell: string }> = [];
    renderWithClient({
      list: {
        sessions: [
          makeSession({
            nativeSessionId: "ses_alpha",
            title: "Resume Alpha",
          }),
          makeSession({
            nativeSessionId: "ses_beta",
            title: "Resume Beta",
          }),
        ],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 2,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      resumeHandler: (request) => {
        calls.push({
          nativeSessionId: request.nativeSessionId,
          shell: request.shell,
        });
        return new Promise<{ command: string }>((resolve) => {
          if (request.nativeSessionId === "ses_alpha") resolveAlpha = resolve;
          else resolveBeta = resolve;
        });
      },
    });

    await user.click(await screen.findByText("Resume Alpha"));
    await user.click(
      screen.getByRole("button", { name: /copy resume command/i }),
    );
    expect(calls).toEqual([{ nativeSessionId: "ses_alpha", shell: "posix" }]);

    // Switch to Beta before Alpha's request settles and copy Beta's command first.
    await user.click(screen.getByText("Resume Beta"));
    await user.click(
      screen.getByRole("button", { name: /copy resume command/i }),
    );
    await act(async () => {
      resolveBeta({ command: "beta-command" });
    });
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith("beta-command");
    });

    // Alpha's late response must neither be shown for Beta nor copied over it.
    await act(async () => {
      resolveAlpha({ command: "alpha-command" });
    });
    expect(screen.queryByText("alpha-command")).not.toBeInTheDocument();
    expect(writeText).toHaveBeenCalledTimes(1);
    expect(writeText).not.toHaveBeenCalledWith("alpha-command");
    expect(calls).toEqual([
      { nativeSessionId: "ses_alpha", shell: "posix" },
      { nativeSessionId: "ses_beta", shell: "posix" },
    ]);
  });

  it("shows no ownership guidance for an external session", async () => {
    const user = userEvent.setup();
    const resumeSpy =
      vi.fn<NonNullable<TestHandlers["getNativeResumeCommand"]>>();
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Plain external history" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      resumeSpy,
    });

    await user.click(await screen.findByText("Plain external history"));
    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: /copy resume command/i }),
      ).not.toBeDisabled();
    });
    expect(resumeSpy).not.toHaveBeenCalled();
    expect(
      screen.queryByText(
        /continue it in its Ora session instead of the original CLI/i,
      ),
    ).toBeNull();
    expect(
      screen.queryByText(
        /ownership could not be verified, so no resume command is offered/i,
      ),
    ).toBeNull();
    expect(screen.queryByText("Ora session")).toBeNull();
    expect(screen.queryByText("Ownership unverified")).toBeNull();
  });

  it("never requests external markdown images when opening a transcript", async () => {
    const { container } = renderWithClient({
      list: {
        sessions: [makeSession({ title: "External image history" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncationReason: "none",
          },
        ],
      },
      transcript: {
        entries: [
          {
            role: "assistant",
            timestamp: null,
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [
              {
                kind: "text",
                text: "See ![remote](https://example.com/a.png) and ![embedded](data:image/png;base64,AAAA)",
              },
            ],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-1",
      },
    });

    fireEvent.click(await screen.findByText("External image history"));

    await waitFor(() => {
      expect(
        screen.getAllByText(/external image not loaded/i).length,
      ).toBeGreaterThan(0);
    });
    // The remote image became a placeholder; only the embedded data: image renders.
    const images = container.querySelectorAll("img");
    expect(images).toHaveLength(1);
    expect(images[0]?.getAttribute("src")).toMatch(/^data:image\//);
  });
});

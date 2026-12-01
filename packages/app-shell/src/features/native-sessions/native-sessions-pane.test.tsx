import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  GetNativeTranscriptResponse,
  ListNativeSessionsResponse,
  NativeSessionSummary,
} from "@ora/contracts";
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
import { NativeSessionsPane } from "./native-sessions-pane";
import { NativeSessionsSidebar } from "./native-sessions-sidebar";
import { useNativeSessionsStore } from "./native-sessions-store";
import {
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

function renderWithClient(options: {
  list: ListNativeSessionsResponse;
  transcript?: GetNativeTranscriptResponse;
  resumeCommand?: string;
}) {
  const handlers: TestHandlers = {
    listNativeSessions: () => Promise.resolve(options.list),
    getNativeTranscript: () =>
      Promise.resolve(
        options.transcript ?? {
          entries: [],
          usage: EMPTY_USAGE,
          nextOffset: null,
          truncated: false,
        },
      ),
    getNativeResumeCommand: () =>
      Promise.resolve({
        command:
          options.resumeCommand ??
          "Set-Location -LiteralPath 'D:/ora-project'; opencode --session ses_1",
      }),
  };
  const client = createTestClient(handlers);
  const queryClient = createTestQueryClient();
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

describe("native sessions formatting and layout", () => {
  beforeEach(() => {
    void appI18n.changeLanguage("en-US");
    // jsdom performs no layout; @tanstack/react-virtual reads offsetHeight for its viewport.
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(640);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(640);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(320);
    useNativeSessionsStore.setState({
      selectedKey: null,
      selectedHarnesses: [],
      selectedProject: null,
      searchQuery: "",
      showEmpty: false,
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

  it("hides zero-message empty sessions by default and displays Pi Agent sessions", async () => {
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
            truncated: false,
          },
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncated: false,
          },
          {
            id: "claude_code",
            displayName: "Claude Code",
            sessionCount: 0,
            status: "not_installed",
            truncated: false,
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
      },
      resumeCommand:
        "Set-Location -LiteralPath 'D:/ora-project'; pi --session pi_1",
    });

    await waitFor(() => {
      expect(screen.getByText("Pi branch check")).toBeTruthy();
    });
    expect(screen.queryByText("Empty shell")).toBeNull();

    fireEvent.click(screen.getByText("Pi branch check"));

    await waitFor(() => {
      expect(screen.getByText("Real question")).toBeTruthy();
    });
    expect(screen.getByText(/1 injected context block hidden/i)).toBeTruthy();
    expect(screen.getByText("2 branches")).toBeTruthy();

    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    const resumeBtn = await screen.findByRole("button", {
      name: /copy resume command/i,
    });
    await waitFor(() => expect(resumeBtn).not.toBeDisabled());
    fireEvent.click(resumeBtn);
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith(
        "Set-Location -LiteralPath 'D:/ora-project'; pi --session pi_1",
      );
    });
  });

  it("keeps activity groups with non-zero tool exits collapsed and avoids destructive red borders or text", async () => {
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
            truncated: false,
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
      },
    });

    await waitFor(() => {
      expect(screen.getByText("Timeout history")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("Timeout history"));

    await waitFor(() => {
      expect(screen.getByText(/2 steps/i)).toBeTruthy();
    });

    // Activity group stays collapsed by default and uses neutral borders instead of red.
    expect(screen.queryByText("Checking repository status")).toBeNull();
    expect(container.querySelector(".border-destructive\\/70")).toBeNull();
    expect(container.querySelector(".text-destructive")).toBeNull();

    // Expanding the group and tool row still renders output in neutral text, not destructive red.
    fireEvent.click(screen.getByText(/2 steps/i));
    await waitFor(() => {
      expect(screen.getByText("bash")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("bash"));
    await waitFor(() => {
      expect(
        screen.getByText("Command timed out after 60 seconds"),
      ).toBeTruthy();
    });
    expect(container.querySelector(".text-destructive")).toBeNull();
  });

  it("offers no resume command for an Ora-owned session and explains where to continue", async () => {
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
            truncated: false,
          },
        ],
      },
    });

    await waitFor(() => {
      expect(screen.getByText("Ora managed run")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("Ora managed run"));

    // The Ora badge replaces the resume control; no copy-resume button is rendered.
    await waitFor(() => {
      expect(screen.getByText("Ora session")).toBeTruthy();
    });
    expect(
      screen.queryByRole("button", { name: /copy resume command/i }),
    ).toBeNull();
  });

  it("shows a truncation notice when a harness list exceeds the hard cap", async () => {
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Newest kept session" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 2000,
            status: "available",
            truncated: true,
          },
        ],
      },
    });

    await waitFor(() => {
      expect(screen.getByText("Newest kept session")).toBeTruthy();
    });
    expect(
      screen.getByText(/the list keeps only each agent's most recent ones/i),
    ).toBeTruthy();
  });

  it("shows a truncation banner when the transcript only covers the tail window", async () => {
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Huge history" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncated: false,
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
            parts: [{ kind: "text", text: "Recent tail answer" }],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: true,
      },
    });

    await waitFor(() => {
      expect(screen.getByText("Huge history")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("Huge history"));

    await waitFor(() => {
      expect(screen.getByText("Recent tail answer")).toBeTruthy();
    });
    expect(
      screen.getByText(/only the most recent messages are shown/i),
    ).toBeTruthy();
  });

  it("offers no resume command when ownership is unverified", async () => {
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
            truncated: false,
          },
        ],
      },
    });

    await waitFor(() => {
      expect(screen.getByText("Unverified ownership run")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("Unverified ownership run"));

    await waitFor(() => {
      expect(screen.getByText("Ownership unverified")).toBeTruthy();
    });
    expect(
      screen.queryByRole("button", { name: /copy resume command/i }),
    ).toBeNull();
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
            truncated: false,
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
      },
    });

    await waitFor(() => {
      expect(screen.getByText("External image history")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("External image history"));

    await waitFor(() => {
      expect(
        screen.getAllByText(/external image not loaded/i).length,
      ).toBeGreaterThan(0);
    });
    // The remote image became a placeholder; only the embedded data: image renders.
    const images = container.querySelectorAll("img");
    expect(images).toHaveLength(1);
    expect(images[0]?.getAttribute("src")).toMatch(/^data:/);
  });
});

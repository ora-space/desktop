import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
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
  /** Replaces the default resume handler, for sequences such as succeed-then-refuse. */
  resumeHandler?: NonNullable<TestHandlers["getNativeResumeCommand"]>;
  /** Spies that observe every transcript and resume call the view makes. */
  transcriptSpy?: NonNullable<TestHandlers["getNativeTranscript"]>;
  resumeSpy?: NonNullable<TestHandlers["getNativeResumeCommand"]>;
}) {
  const transcriptPage = options.transcript ?? {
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
      return Promise.resolve(transcriptPage);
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
            truncationReason: null,
          },
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncated: false,
            truncationReason: null,
          },
          {
            id: "claude_code",
            displayName: "Claude Code",
            sessionCount: 0,
            status: "not_installed",
            truncated: false,
            truncationReason: null,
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
        generation: "gen-1",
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
            truncationReason: null,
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
        generation: "gen-1",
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
            truncationReason: null,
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
    // The reason is visible status text, not only a tooltip.
    expect(
      screen.getByText(
        /continue it in its Ora session instead of the original CLI/i,
      ),
    ).toBeTruthy();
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
            truncationReason: "session_cap",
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
            truncationReason: null,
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
        generation: "gen-1",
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
            truncationReason: null,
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
    expect(
      screen.getByText(
        /ownership is unverified and no resume command is offered/i,
      ),
    ).toBeTruthy();
  });

  // Remote, reference-style, local-path and `file:` images in both the user bubble and the
  // assistant body all render as placeholders; only embedded data: images become <img>.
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

  it("never requests external markdown images from the user bubble or the assistant body", async () => {
    const body = [IMAGE_DEFINITIONS, ...IMAGE_SPELLINGS].join("\n\n");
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
            truncationReason: null,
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
            parts: [{ kind: "text", text: body }],
          },
          {
            role: "assistant",
            timestamp: null,
            model: null,
            subagentOf: null,
            parts: [{ kind: "text", text: body }],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-1",
      },
    });

    await waitFor(() => {
      expect(screen.getByText("External image history")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("External image history"));

    // Six blocked spellings per role: two placeholders per image spelling...
    await waitFor(() => {
      expect(screen.getAllByText(/external image not loaded/i)).toHaveLength(
        (IMAGE_SPELLINGS.length - 1) * 2,
      );
    });
    // ...and exactly the two embedded data: images render, one per role.
    const images = Array.from(container.querySelectorAll("img"));
    expect(images).toHaveLength(2);
    for (const image of images) {
      expect(image.getAttribute("src")).toBe("data:image/png;base64,AAAA");
    }
  });

  it("renders an embedded image part as a thumbnail that previews in place", async () => {
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Screenshot session" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncated: false,
            truncationReason: null,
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

    await waitFor(() => {
      expect(screen.getByText("Screenshot session")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("Screenshot session"));

    const thumbnail = await screen.findByRole("button", {
      name: "Image preview",
    });
    expect(thumbnail.querySelector("img")?.getAttribute("src")).toBe(
      "data:image/jpeg;base64,BBBB",
    );

    fireEvent.click(thumbnail);
    // The preview opens in a dialog portal; both images stay on the embedded data: source.
    const dialog = await screen.findByRole("dialog");
    const preview = dialog.querySelector("img");
    expect(preview?.getAttribute("src")).toBe("data:image/jpeg;base64,BBBB");
    expect(document.querySelectorAll("img")).toHaveLength(2);
    expect(screen.queryByText(/external image not loaded/i)).toBeNull();
  });

  it("refresh refetches the open transcript and its resume command along with the list", async () => {
    const transcriptSpy =
      vi.fn<NonNullable<TestHandlers["getNativeTranscript"]>>();
    const resumeSpy =
      vi.fn<NonNullable<TestHandlers["getNativeResumeCommand"]>>();
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Live history" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncated: false,
            truncationReason: null,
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
            parts: [{ kind: "text", text: "Answer so far" }],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-1",
      },
      transcriptSpy,
      resumeSpy,
    });

    await waitFor(() => {
      expect(screen.getByText("Live history")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("Live history"));
    await waitFor(() => {
      expect(screen.getByText("Answer so far")).toBeTruthy();
    });
    expect(transcriptSpy).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(resumeSpy).toHaveBeenCalledTimes(1));

    // Agent files change outside Ora's event stream; one refresh re-reads everything shown.
    fireEvent.click(screen.getByRole("button", { name: "Refresh list" }));
    await waitFor(() => {
      expect(transcriptSpy).toHaveBeenCalledTimes(2);
      expect(resumeSpy).toHaveBeenCalledTimes(2);
    });
  });

  it("stops offering the resume command once the backend refuses it after a refresh", async () => {
    let calls = 0;
    const resumeSpy = vi.fn<
      NonNullable<TestHandlers["getNativeResumeCommand"]>
    >(() => {
      calls += 1;
      // The first read succeeds; the refresh re-reads a store that no longer proves the
      // session external (the bindings changed underneath it), and the backend refuses.
      return calls === 1
        ? Promise.resolve({
            command:
              "Set-Location -LiteralPath 'D:/ora-project' -ErrorAction Stop; opencode --session ses_1",
          })
        : Promise.reject(
            new RemoteContractError(
              {
                code: "invalid_request",
                params: {},
                requestId: "00000000-0000-4000-8000-000000000001",
              },
              null,
            ),
          );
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
            truncated: false,
            truncationReason: null,
          },
        ],
      },
      resumeHandler: resumeSpy,
    });

    await waitFor(() => {
      expect(screen.getByText("Newly Ora-owned")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("Newly Ora-owned"));
    const resumeBtn = await screen.findByRole("button", {
      name: /copy resume command/i,
    });
    await waitFor(() => expect(resumeBtn).not.toBeDisabled());
    // The request names only the session and the shell: the directory comes from the store.
    expect(resumeSpy.mock.calls[0]?.[0]).toEqual({
      harness: "opencode",
      nativeSessionId: "ses_1",
      shell: "posix",
    });

    fireEvent.click(screen.getByRole("button", { name: "Refresh list" }));
    await waitFor(() => expect(resumeSpy).toHaveBeenCalledTimes(2));
    // react-query keeps the last good `data` on a failed refetch; the stale command must
    // not stay copyable.
    await waitFor(() => expect(resumeBtn).toBeDisabled());
  });

  it("shows no ownership guidance for an external session", async () => {
    renderWithClient({
      list: {
        sessions: [makeSession({ title: "Plain external history" })],
        harnesses: [
          {
            id: "opencode",
            displayName: "OpenCode",
            sessionCount: 1,
            status: "available",
            truncated: false,
            truncationReason: null,
          },
        ],
      },
    });

    await waitFor(() => {
      expect(screen.getByText("Plain external history")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("Plain external history"));
    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: /copy resume command/i }),
      ).not.toBeDisabled();
    });
    expect(
      screen.queryByText(
        /continue it in its Ora session instead of the original CLI/i,
      ),
    ).toBeNull();
    expect(
      screen.queryByText(
        /ownership is unverified and no resume command is offered/i,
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
            truncated: false,
            truncationReason: null,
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
        generation: "gen-1",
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

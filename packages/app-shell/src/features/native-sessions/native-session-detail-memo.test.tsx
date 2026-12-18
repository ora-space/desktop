import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  GetNativeTranscriptResponse,
  NativeSessionSummary,
} from "@ora/contracts";
import { createChatStore } from "@ora/chat";
import { TooltipProvider } from "@ora/ui";
import { PlatformProvider } from "../../platform";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { createTestClient } from "../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createStubPlatform } from "../../test/stub-platform";

void appI18n;

const markdownRenderCounts = new Map<string, number>();

vi.mock("../chat/markdown-message", () => ({
  MarkdownDocument: ({ content }: { content: string }) => {
    markdownRenderCounts.set(
      content,
      (markdownRenderCounts.get(content) ?? 0) + 1,
    );
    return <div>{content}</div>;
  },
}));

import { NativeSessionDetail } from "./native-session-detail";

const EMPTY_USAGE = {
  inputTokens: 0,
  outputTokens: 0,
  reasoningTokens: 0,
  cacheReadTokens: 0,
  cacheWriteTokens: 0,
  costUsd: null,
};

const SESSION: NativeSessionSummary = {
  harness: "opencode",
  nativeSessionId: "ses_memo",
  origin: "external",
  cwd: "D:/ora-project",
  title: "Memo check",
  firstPrompt: "First turn",
  model: "glm-5.4",
  createdAt: new Date().toISOString(),
  updatedAt: new Date().toISOString(),
  usage: { ...EMPTY_USAGE, inputTokens: 500, outputTokens: 100 },
  subagentCount: 0,
  messageCount: 2,
  branchCount: 1,
  statsTruncated: false,
};

describe("NativeSessionDetail turn memoization", () => {
  beforeEach(async () => {
    markdownRenderCounts.clear();
    await act(() => appI18n.changeLanguage("en-US"));
  });

  it("does not re-render memoized turns when copying cwd, opening resume preview, or loading page 2", async () => {
    const user = userEvent.setup();
    const pages: Record<number, GetNativeTranscriptResponse> = {
      0: {
        entries: [
          {
            role: "user",
            timestamp: "2026-01-01T00:00:00Z",
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [{ kind: "text", text: "Page one user prompt" }],
          },
          {
            role: "assistant",
            timestamp: "2026-01-01T00:00:01Z",
            model: "glm-5.4",
            subagentOf: null,
            subagentLabel: null,
            parts: [{ kind: "text", text: "Page one assistant reply" }],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: 2,
        truncated: false,
        generation: "gen-stable",
      },
      2: {
        entries: [
          {
            role: "user",
            timestamp: "2026-01-01T00:00:02Z",
            model: null,
            subagentOf: null,
            subagentLabel: null,
            parts: [{ kind: "text", text: "Page two user prompt" }],
          },
        ],
        usage: EMPTY_USAGE,
        nextOffset: null,
        truncated: false,
        generation: "gen-stable",
      },
    };

    const client = createTestClient({
      getNativeTranscript: async (request) => pages[request.offsetEntries]!,
      getNativeResumeCommand: async () => ({
        command: "cd -- 'D:/ora-project' && opencode --session ses_memo",
      }),
    });
    const queryClient = createTestQueryClient();
    const chatStore = createChatStore(client.session);
    const Wrapper = createHookWrapper(client, queryClient, chatStore);

    const writeText = vi
      .spyOn(navigator.clipboard, "writeText")
      .mockResolvedValue(undefined);

    render(
      <AppI18nProvider>
        <PlatformProvider adapter={createStubPlatform()}>
          <TooltipProvider>
            <Wrapper>
              <NativeSessionDetail
                session={SESSION}
                harnessDisplayName="OpenCode"
              />
            </Wrapper>
          </TooltipProvider>
        </PlatformProvider>
      </AppI18nProvider>,
    );

    expect(await screen.findByText("Page one user prompt")).toBeInTheDocument();
    expect(screen.getByText("Page one assistant reply")).toBeInTheDocument();

    const userCountBefore = markdownRenderCounts.get("Page one user prompt");
    const assistantCountBefore = markdownRenderCounts.get(
      "Page one assistant reply",
    );
    expect(userCountBefore).toBe(1);
    expect(assistantCountBefore).toBe(1);

    // Toggling header copy-path state must not re-render existing turns.
    await user.click(screen.getByTitle("Click to copy working directory"));
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith("D:/ora-project");
    });
    expect(await screen.findByText("Copied")).toBeInTheDocument();
    expect(markdownRenderCounts.get("Page one user prompt")).toBe(
      userCountBefore,
    );
    expect(markdownRenderCounts.get("Page one assistant reply")).toBe(
      assistantCountBefore,
    );

    // Opening the resume preview popover must not re-render existing turns.
    await user.click(
      screen.getByRole("button", { name: "Preview command & switch shell" }),
    );
    expect(
      await screen.findByText(
        "cd -- 'D:/ora-project' && opencode --session ses_memo",
      ),
    ).toBeInTheDocument();
    expect(markdownRenderCounts.get("Page one user prompt")).toBe(
      userCountBefore,
    );
    expect(markdownRenderCounts.get("Page one assistant reply")).toBe(
      assistantCountBefore,
    );

    // Appending page 2 renders only the new turn; existing page-1 turns stay memoized.
    await user.click(
      screen.getByRole("button", { name: "Load more messages" }),
    );
    expect(await screen.findByText("Page two user prompt")).toBeInTheDocument();
    expect(markdownRenderCounts.get("Page one user prompt")).toBe(
      userCountBefore,
    );
    expect(markdownRenderCounts.get("Page one assistant reply")).toBe(
      assistantCountBefore,
    );
    expect(markdownRenderCounts.get("Page two user prompt")).toBe(1);
  });
});

import { createElement, type ReactNode } from "react";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { locateSessionChild } from "./session-child-navigation";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ChatTurn } from "@ora/chat";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppI18nProvider } from "../../i18n/i18n";
import "../../i18n/i18n-instance";
import { ContractsClientContext } from "../../contracts-client-context";
import { ChatStoreContext } from "../../chat-store-context";
import { createChatStore } from "@ora/chat";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { ConversationNavigator } from "./conversation-navigator";
import { MessageList } from "./message-list";
import { MESSAGE_LIST_VIRTUALIZE_MIN_ROWS } from "./message-list-rows";

/**
 * Gives the row virtualizer a viewport size in jsdom. jsdom performs no
 * layout, so every element reports zero offsetHeight and the window would
 * compute as empty; @tanstack/react-virtual reads offsetHeight for its rect.
 */
function mockViewportSize(height: number) {
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(
    height,
  );
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(
    height,
  );
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(800);
}

function completedTurn(index: number): ChatTurn {
  return {
    id: `turn-${index}`,
    userMessage: {
      kind: "message",
      id: `turn-${index}-user`,
      role: "user",
      content: `prompt ${index}`,
      createdAt: index,
    },
    items: [
      {
        kind: "message",
        id: `turn-${index}-assistant`,
        role: "assistant",
        content: `answer ${index}`,
        createdAt: index,
      },
    ],
    status: "completed",
    stopReason: null,
    error: null,
    createdAt: index,
  };
}

function renderList(turns: ChatTurn[]) {
  const client = createTestClient({} satisfies TestHandlers);
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: 0 } },
  });
  const chatStore = createChatStore(client.session);
  const wrapper = ({ children }: { children: ReactNode }) =>
    createElement(
      QueryClientProvider,
      { client: queryClient },
      createElement(
        ContractsClientContext.Provider,
        { value: client },
        createElement(
          ChatStoreContext.Provider,
          { value: chatStore },
          createElement(AppI18nProvider, null, children),
        ),
      ),
    );
  return render(
    <main data-session-transcript="session">
      <MessageList turns={turns} userName="Eric" isResponding={false} />
    </main>,
    { wrapper },
  );
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("MessageList virtualization", () => {
  it("windows embedded ticks while retaining history, jumps and the live tail", async () => {
    const user = userEvent.setup();
    const onNavigate = vi.fn();
    const turns = Array.from({ length: 500 }, (_, i) => completedTurn(i));
    const rail = (activeAnchorId: string, history = turns) => (
      <AppI18nProvider>
        <ConversationNavigator
          turns={history}
          hideInitialUserMessage
          placement="container"
          activeAnchorId={activeAnchorId}
          isAtTail={false}
          onNavigate={onNavigate}
          onNavigateToTail={vi.fn()}
        />
      </AppI18nProvider>
    );
    const { rerender } = render(rail("turn-499:response"));
    const list = screen.getByTestId("conversation-anchor-list");
    const track = screen.getByTestId("conversation-anchor-track");
    Object.defineProperty(track, "scrollHeight", { value: 999 * 16 });
    const tick = (id: string) =>
      list.querySelector<HTMLButtonElement>(
        `[data-conversation-anchor-id="${id}"]`,
      );
    expect(list.querySelectorAll("button").length).toBeLessThanOrEqual(36);
    expect(tick("turn-499:response")).toHaveAttribute(
      "aria-current",
      "location",
    );
    expect(tick("turn-0:response")).toBeNull();
    act(() => tick("turn-499:response")!.focus());
    fireEvent.scroll(list, { target: { scrollTop: 0 } });
    expect(tick("turn-0:response")).toHaveFocus();
    expect(tick("turn-0:user")).toBeNull();
    await user.click(tick("turn-0:response")!);
    expect(onNavigate).toHaveBeenCalledWith("turn-0:response");
    rerender(rail("turn-250:user"));
    expect(tick("turn-250:user")).toHaveAttribute("aria-current", "location");
    rerender(rail("turn-500:response", [...turns, completedTurn(500)]));
    expect(tick("turn-500:response")).toHaveAttribute(
      "aria-current",
      "location",
    );
    const other = [completedTurn(701), completedTurn(702)];
    rerender(rail("turn-702:response", other));
    expect(list.querySelectorAll("button")).toHaveLength(3);
    expect(tick("turn-500:response")).toBeNull();
    rerender(rail("turn-499:response"));
    expect(tick("turn-499:response")).toHaveAttribute(
      "aria-current",
      "location",
    );
  });

  it("does not mount the entire transcript before a viewport is measured", () => {
    mockViewportSize(0);
    const count = MESSAGE_LIST_VIRTUALIZE_MIN_ROWS * 3;
    renderList(
      Array.from({ length: count }, (_, index) => completedTurn(index)),
    );
    expect(screen.queryByText("answer 12")).not.toBeInTheDocument();
    expect(screen.queryByText(`answer ${count - 1}`)).not.toBeInTheDocument();
  });

  it("keeps a located child in view when deferred layout resizes the transcript", async () => {
    let resize: ResizeObserverCallback | undefined;
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(callback: ResizeObserverCallback) {
          resize = callback;
        }
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    );
    const child = completedTurn(1);
    child.items[0]!.metadata = {
      "opencode/child-session": { id: "child", parentID: "root", depth: 1 },
    };
    renderList([child, completedTurn(2)]);
    const scroller = screen.getByTestId("message-list");
    Object.defineProperty(scroller, "scrollHeight", { value: 3000 });
    scroller.scrollTop = 2500;
    act(() => {
      locateSessionChild("session", "turn-1:display:subagent:child");
    });
    await waitFor(() =>
      expect(
        document.querySelector('[data-subagent-group="child"] button'),
      ).toHaveFocus(),
    );
    scroller.scrollTop = 120;
    act(() => resize?.([], {} as ResizeObserver));
    expect(scroller.scrollTop).toBe(120);
    await userEvent.setup().keyboard("{Enter}");
    expect(screen.getByText("answer 1")).toBeVisible();
  });
  it("locates an offscreen child in the owning session without duplicating its tree", async () => {
    mockViewportSize(480);
    vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(
      100_000,
    );
    const turns = Array.from({ length: 40 }, (_, index) =>
      completedTurn(index + 1),
    );
    turns[39]!.items[0]!.metadata = {
      "opencode/child-session": {
        id: "child",
        parentID: "root",
        depth: 1,
        title: "Offscreen worker",
      },
    };
    renderList(turns);
    const scroller = screen.getByTestId("message-list");
    Object.defineProperty(scroller, "scrollTo", {
      configurable: true,
      value: (options: ScrollToOptions) => {
        scroller.scrollTop = options.top ?? 0;
        scroller.dispatchEvent(new Event("scroll"));
      },
    });
    expect(document.querySelector('[data-subagent-group="child"]')).toBeNull();
    expect(
      locateSessionChild("other-session", "turn-40:display:subagent:child"),
    ).toBe(false);
    act(() => {
      expect(
        locateSessionChild("session", "turn-40:display:subagent:child"),
      ).toBe(true);
    });
    await waitFor(() =>
      expect(
        document.querySelector('[data-subagent-group="child"] button'),
      ).toHaveFocus(),
    );
    expect(
      document.querySelectorAll('[data-subagent-group="child"]'),
    ).toHaveLength(1);
  });
  it("keeps a short thread fully mounted without a measured viewport", () => {
    renderList([completedTurn(1), completedTurn(2)]);
    expect(screen.getByText("prompt 1")).toBeInTheDocument();
    expect(screen.getByText("prompt 2")).toBeInTheDocument();
    expect(document.querySelectorAll("[data-index]")).toHaveLength(0);
  });

  it("mounts only a window of rows once the thread exceeds the threshold", () => {
    mockViewportSize(480);
    const turns = Array.from({ length: 40 }, (_item, index) =>
      completedTurn(index + 1),
    );
    expect(turns.length * 3 + 1).toBeGreaterThan(
      MESSAGE_LIST_VIRTUALIZE_MIN_ROWS,
    );
    renderList(turns);

    expect(screen.getByText("prompt 1")).toBeInTheDocument();
    expect(screen.queryByText("prompt 40")).not.toBeInTheDocument();
    // Absolute rows ignore the padding of their own container, so another one has to hold it.
    const rows = document.querySelector("[data-index]")!.parentElement!;
    expect(rows).toHaveAttribute("data-slot", "message-rows");
    expect(rows.className).not.toMatch(/\bp[xytb]?-/);
    expect(rows.parentElement).toHaveClass("px-3", "sm:px-5");
    const mounted = document.querySelectorAll("[data-index]").length;
    expect(mounted).toBeGreaterThan(0);
    expect(mounted).toBeLessThan(turns.length);
  });
});

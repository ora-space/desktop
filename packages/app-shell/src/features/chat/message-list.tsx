import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { SESSION_CHILD_NAVIGATION } from "./session-child-navigation";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  forcePlainTextClipboard,
  selectElementContents,
  serializeSelectionPlainText,
  TextEditContextMenu,
  writeClipboardText,
} from "../editor/text-edit-context-menu";
import {
  ConversationNavigator,
  type ConversationNavigationPresentation,
} from "./conversation-navigator";
import { useConversationNavigation } from "./conversation-navigation";
import type { ChatModelChange, ChatTurn } from "@ora/chat";
import { useTaskWorkspace } from "../../state/hooks/use-task-workspace";
import { useWorkspaceRoot } from "../../state/hooks/use-workspace-cwd";
import {
  collectCumulativeArtifactIndices,
  type TurnArtifactCacheEntry,
} from "./chat-link/artifact-index";
import {
  ChatLinkContext,
  type ChatLinkContextValue,
} from "./chat-link/context";
import { OperationNavigation } from "./operation-notes";
import { isWrittenByUser } from "./latest-operations";
import { MessageListRowView } from "./message-list-row";
import {
  buildMessageListRows,
  estimateMessageListRowSize,
  MESSAGE_LIST_VIRTUALIZE_MIN_ROWS,
  rowIndexForAnchor,
  rowIndexForOperation,
} from "./message-list-rows";
import type * as acp from "@agentclientprotocol/sdk";
import type { SessionSetupPresentation } from "./session-setup";

interface MessageListProps {
  turns: ChatTurn[];
  /** Model switches to draw between the turns they happened after. */
  modelChanges?: ChatModelChange[];
  userName: string;
  isResponding: boolean;
  /** Ephemeral new-session and handoff timings; history replay intentionally omits them. */
  sessionSetups?: SessionSetupPresentation[];
  taskId?: string;
  projectId?: string;
  workspaceId?: string;
  availableCommands?: acp.AvailableCommand[];
  /** Optional presentation override for chats embedded inside another surface. */
  conversationNavigation?: ConversationNavigationPresentation;
  /** An operation whose card is to be shown; each request counts once. */
  located?: { operationId: string; request: number } | null;
  /** Shown after the last turn, and able to lead to cards of the conversation. */
  footer?: ReactNode;
}

const EMPTY_MODEL_CHANGES: ChatModelChange[] = [];

/** The scrollable turn thread, kept pinned to live ACP activity unless the reader scrolls away. */
export function MessageList({
  turns,
  modelChanges = EMPTY_MODEL_CHANGES,
  userName,
  isResponding,
  sessionSetups = [],
  taskId,
  projectId,
  workspaceId,
  availableCommands = [],
  conversationNavigation,
  located = null,
  footer,
}: MessageListProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const workspaceQuery = useTaskWorkspace(taskId);
  const { root: workspaceRoot, onServer } = useWorkspaceRoot(
    taskId === undefined ? workspaceId : undefined,
  );
  const cwd = workspaceQuery.data?.rootPath ?? workspaceRoot ?? null;
  const parkedSelectionTextRef = useRef("");
  /** Select All must survive menu close: Base UI restores focus and drops the range. */
  const restoreSelectAllRef = useRef(false);
  const [menuHasSelection, setMenuHasSelection] = useState(false);
  const [artifactCache] = useState(
    () => new Map<string, TurnArtifactCacheEntry>(),
  );
  const [viewportHeight, setViewportHeight] = useState(0);
  const artifactIndices = useMemo(
    () => collectCumulativeArtifactIndices(turns, artifactCache),
    [artifactCache, turns],
  );
  const artifactIndex = useMemo(
    () => artifactIndices.at(-1) ?? { edited: [], referenced: [] },
    [artifactIndices],
  );
  const chatLinkValue = useMemo(() => {
    if (taskId !== undefined) {
      return { index: artifactIndex, taskId, cwd };
    }
    if (projectId !== undefined) {
      return { index: artifactIndex, cwd, onServer };
    }
    return null;
  }, [artifactIndex, cwd, onServer, projectId, taskId]);
  const lastTurn = turns.at(-1);
  const lastAnchorId =
    lastTurn === undefined
      ? null
      : `${lastTurn.id}:${lastTurn.items.length === 0 && lastTurn.status === "streaming" ? "user" : "response"}`;
  const lastItem = lastTurn?.items.at(-1);
  // A turn that Ora begins must not take a reader away from what they are reading.
  const userTurns = turns.filter(isWrittenByUser);
  const lastUserMessageId = userTurns.at(-1)?.userMessage.id;
  // Hide the running indicator while the answer itself is streaming: the growing
  // text already shows the agent is live, so a second "working" line under it
  // just reads as noise. It returns for thoughts, tool calls, and the waits between.
  const streamingBody =
    lastItem?.kind === "message" && lastItem.role === "assistant";
  // A retried turn keeps the indicator even under streaming text: the stalled
  // attempt may have left an assistant message as the last item, and the retry
  // count is the only thing telling the user why the answer restarted.
  const retrying =
    lastTurn?.status === "streaming" && lastTurn.retry !== undefined;
  const showRunning =
    isResponding &&
    !sessionSetups.some((setup) => setup.status === "connecting") &&
    (sessionSetups.every((setup) => setup.turnIndex !== turns.length - 1) ||
      lastTurn?.responseStartedAt !== undefined) &&
    (!streamingBody || retrying);
  const rows = useMemo(
    () => buildMessageListRows(turns, modelChanges, showRunning, sessionSetups),
    [modelChanges, sessionSetups, showRunning, turns],
  );
  const windowed =
    viewportHeight > 0 && rows.length >= MESSAGE_LIST_VIRTUALIZE_MIN_ROWS;

  useLayoutEffect(() => {
    const element = scrollRef.current;
    if (element === null) return;
    const sync = () => {
      const next = element.clientHeight;
      setViewportHeight((current) => (current === next ? current : next));
    };
    sync();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(sync);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  // eslint-disable-next-line react-hooks/incompatible-library -- the virtualizer instance is consumed during render (getTotalSize / getVirtualItems); compiler memoization of this list is not required
  const virtualizer = useVirtualizer({
    count: rows.length,
    enabled: windowed,
    getScrollElement: () => scrollRef.current,
    estimateSize: (index) => estimateMessageListRowSize(rows[index]!),
    overscan: 6,
    getItemKey: (index) => rows[index]?.key ?? index,
    // Scroll restoration and follow-tail write scrollTop from layout effects.
    // A sync flush there trips React's "flushSync was called from inside a
    // lifecycle method" warning and the clean-stderr test gate.
    useFlushSync: false,
  });

  const ensureAnchorMounted = useCallback(
    (anchorId: string) => {
      if (!windowed) return;
      const index = rowIndexForAnchor(rows, turns, anchorId);
      if (index < 0) return;
      virtualizer.scrollToIndex(index, { align: "start" });
    },
    [rows, turns, virtualizer, windowed],
  );

  const navigation = useConversationNavigation({
    scrollRef,
    contentRef,
    followTailKey: `${userTurns.length}:${lastUserMessageId ?? ""}`,
    lastAnchorId,
    ensureAnchorMounted,
  });

  const [childTarget, setChildTarget] = useState<string>();
  const { pauseFollowing } = navigation;
  useEffect(() => {
    const transcript = scrollRef.current?.closest("[data-session-transcript]");
    if (!transcript) return;
    const locate = (event: Event) => {
      if (!(event instanceof CustomEvent) || typeof event.detail !== "string")
        return;
      if (
        !rows.some((row) => row.key === event.detail && row.type === "display")
      )
        return;
      event.preventDefault();
      pauseFollowing();
      setChildTarget(event.detail);
    };
    transcript.addEventListener(SESSION_CHILD_NAVIGATION, locate);
    return () =>
      transcript.removeEventListener(SESSION_CHILD_NAVIGATION, locate);
  }, [rows, pauseFollowing]);

  const [operationRow, setOperationRow] = useState<string>();
  const navigateToOperation = useCallback(
    (operationId: string) => {
      const row = rows[rowIndexForOperation(rows, turns, operationId)];
      if (row === undefined) return;
      pauseFollowing();
      setOperationRow(row.key);
    },
    [pauseFollowing, rows, turns],
  );

  const [locatedRequest, setLocatedRequest] = useState(located?.request);
  if (located !== null && located.request !== locatedRequest) {
    setLocatedRequest(located.request);
    navigateToOperation(located.operationId);
  }

  // Wait for a windowed row to mount before focusing its existing expandable tree.
  const virtualRows = virtualizer.getVirtualItems();
  useLayoutEffect(() => {
    if (!childTarget) return;
    const target = Array.from(
      contentRef.current?.querySelectorAll<HTMLElement>(
        "[data-session-child-row]",
      ) ?? [],
    ).find((node) => node.dataset.sessionChildRow === childTarget);
    if (target) {
      target.scrollIntoView?.({ block: "center" });
      // The dialog releases its modal inert boundary during unmount. Focus only
      // after that cleanup so the browser can focus the existing transcript.
      const frame = requestAnimationFrame(() => {
        target
          .querySelector<HTMLElement>("button")
          ?.focus({ preventScroll: true });
        setChildTarget(undefined);
      });
      return () => cancelAnimationFrame(frame);
    } else if (windowed) {
      const index = rows.findIndex((row) => row.key === childTarget);
      if (index >= 0) virtualizer.scrollToIndex(index, { align: "center" });
    }
  }, [childTarget, windowed, rows, virtualizer, virtualRows]);

  useLayoutEffect(() => {
    if (operationRow === undefined) return;
    const target = Array.from(
      contentRef.current?.querySelectorAll<HTMLElement>("[data-row]") ?? [],
    ).find((node) => node.dataset.row === operationRow);
    if (target) {
      target.scrollIntoView?.({ block: "center" });
      const frame = requestAnimationFrame(() => {
        target
          .querySelector<HTMLElement>("button")
          ?.focus({ preventScroll: true });
        setOperationRow(undefined);
      });
      return () => cancelAnimationFrame(frame);
    }
    if (!windowed) return;
    const index = rows.findIndex((row) => row.key === operationRow);
    if (index >= 0) virtualizer.scrollToIndex(index, { align: "center" });
  }, [operationRow, windowed, rows, virtualizer, virtualRows]);

  const chatLinkForTurn = useCallback(
    (turnIndex: number): ChatLinkContextValue | null => {
      const turnIndexValue = artifactIndices[turnIndex] ?? {
        edited: [],
        referenced: [],
      };
      if (taskId !== undefined) {
        return { index: turnIndexValue, taskId, cwd };
      }
      if (projectId !== undefined) {
        return { index: turnIndexValue, cwd, onServer };
      }
      return null;
    },
    [artifactIndices, cwd, onServer, projectId, taskId],
  );

  const renderedRows = windowed
    ? virtualRows.map((virtualItem) => {
        const row = rows[virtualItem.index];
        if (row === undefined) return null;
        return (
          <div
            key={row.key}
            data-index={virtualItem.index}
            ref={virtualizer.measureElement}
            className="absolute left-0 top-0 w-full"
            style={{ transform: `translateY(${virtualItem.start}px)` }}
          >
            <MessageListRowView
              row={row}
              turns={turns}
              userName={userName}
              availableCommands={availableCommands}
              chatLinkForTurn={chatLinkForTurn}
            />
          </div>
        );
      })
    : rows.map((row) => (
        <MessageListRowView
          key={row.key}
          row={row}
          turns={turns}
          userName={userName}
          availableCommands={availableCommands}
          chatLinkForTurn={chatLinkForTurn}
        />
      ));

  return (
    <ChatLinkContext.Provider value={chatLinkValue}>
      <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden">
        <div className="min-h-0 flex-1 overflow-hidden">
          <TextEditContextMenu
            editable={false}
            hasSelection={menuHasSelection}
            onOpenChange={(open) => {
              if (open || !restoreSelectAllRef.current) {
                return;
              }
              restoreSelectAllRef.current = false;
              const root = contentRef.current;
              if (root === null) {
                return;
              }
              // Wait a frame so focus restoration finishes before re-selecting.
              requestAnimationFrame(() => {
                selectElementContents(root);
                parkedSelectionTextRef.current = serializeSelectionPlainText();
                setMenuHasSelection(parkedSelectionTextRef.current.length > 0);
              });
            }}
            trigger={
              <div
                ref={scrollRef}
                onScroll={navigation.handleScroll}
                onWheel={(event) => navigation.handleWheel(event.deltaY)}
                onPointerDown={navigation.beginPointerScroll}
                onPointerUp={navigation.endPointerScroll}
                onPointerCancel={navigation.endPointerScroll}
                onTouchStart={navigation.beginPointerScroll}
                onTouchEnd={navigation.endPointerScroll}
                onTouchCancel={navigation.endPointerScroll}
                data-testid="message-list"
                aria-live="polite"
                className="scrollbar-hide h-full min-h-0 flex-1 animate-in overflow-y-auto fade-in duration-500"
                onContextMenu={() => {
                  const text = serializeSelectionPlainText();
                  parkedSelectionTextRef.current = text;
                  setMenuHasSelection(text.length > 0);
                }}
                onCopy={(event) => {
                  // Path dumps render as ChatFileLink buttons with user-select:none;
                  // serialize from the DOM so filenames are not dropped.
                  forcePlainTextClipboard(event);
                }}
              />
            }
            onCut={() => undefined}
            onCopy={() => {
              const text = parkedSelectionTextRef.current;
              if (text.length === 0) {
                return;
              }
              void writeClipboardText(text);
            }}
            onPaste={() => undefined}
            onSelectAll={() => {
              const root = contentRef.current;
              if (root === null) {
                return;
              }
              selectElementContents(root);
              parkedSelectionTextRef.current = serializeSelectionPlainText();
              setMenuHasSelection(parkedSelectionTextRef.current.length > 0);
              restoreSelectAllRef.current =
                parkedSelectionTextRef.current.length > 0;
            }}
          >
            <div
              ref={contentRef}
              className="mx-auto w-full max-w-[760px] px-3 pb-4 pt-5 sm:px-5 sm:pt-8"
              style={
                windowed
                  ? { height: virtualizer.getTotalSize(), position: "relative" }
                  : undefined
              }
            >
              <OperationNavigation.Provider value={navigateToOperation}>
                {renderedRows}
              </OperationNavigation.Provider>
            </div>
            {footer && (
              <div className="mx-auto w-full max-w-[760px] px-3 pb-4 sm:px-5">
                <OperationNavigation.Provider value={navigateToOperation}>
                  {footer}
                </OperationNavigation.Provider>
              </div>
            )}
          </TextEditContextMenu>
        </div>
        <ConversationNavigator
          {...conversationNavigation}
          turns={turns}
          activeAnchorId={navigation.activeAnchorId}
          isAtTail={navigation.isAtTail}
          onNavigate={navigation.navigateToAnchor}
          onNavigateToTail={navigation.navigateToTail}
        />
      </div>
    </ChatLinkContext.Provider>
  );
}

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
import { useArtifactIndices } from "./chat-link/use-artifact-indices";
import {
  ChatLinkContext,
  type ChatLinkContextValue,
} from "./chat-link/context";
import { OperationNavigation } from "./operation-notes";
import { isWrittenByUser } from "./latest-operations";
import {
  buildMessageListRows,
  estimateMessageListRowSize,
  MESSAGE_LIST_VIRTUALIZE_MIN_ROWS,
  rowIndexForAnchor,
  rowIndexForOperation,
  type BranchDividerPlacement,
} from "./message-list-rows";
import {
  MessageListRowView,
  type MessageActionsProps,
} from "./message-list-row";
import type * as acp from "@agentclientprotocol/sdk";
import type { SessionSetupPresentation } from "./session-setup";

interface MessageListProps {
  turns: ChatTurn[];
  hideInitialUserMessage?: boolean;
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
  /** Branch inheritance boundary drawn between inherited and new turns. */
  branchDivider?: BranchDividerPlacement;
  /** Edit and branch actions for historical turns. */
  actions?: MessageActionsProps;
}

const EMPTY_SESSION_SETUPS: SessionSetupPresentation[] = [];
const EMPTY_MODEL_CHANGES: ChatModelChange[] = [];

/** The scrollable turn thread, kept pinned to live ACP activity unless the reader scrolls away. */
export function MessageList({
  turns,
  hideInitialUserMessage = false,
  modelChanges = EMPTY_MODEL_CHANGES,
  userName,
  isResponding,
  sessionSetups = EMPTY_SESSION_SETUPS,
  taskId,
  projectId,
  workspaceId,
  availableCommands = [],
  conversationNavigation,
  located = null,
  footer,
  branchDivider,
  actions,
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
  const embedded = conversationNavigation?.placement === "container";
  const artifactIndices = useArtifactIndices(
    turns,
    taskId !== undefined || projectId !== undefined,
    embedded,
    onServer,
  );
  const artifactIndex = artifactIndices?.[turns.length - 1];
  const chatLinkValue = useMemo(() => {
    if (!artifactIndex) return null;
    if (taskId !== undefined) {
      return { index: artifactIndex, taskId, cwd };
    }
    if (projectId !== undefined) {
      return { index: artifactIndex, cwd, onServer };
    }
    return null;
  }, [artifactIndex, cwd, onServer, projectId, taskId]);
  const lastTurn = turns.at(-1);
  const awaitingResponse =
    lastTurn?.items.length === 0 && lastTurn.status === "streaming";
  const lastAnchorId =
    lastTurn === undefined ||
    (hideInitialUserMessage && turns.length === 1 && awaitingResponse)
      ? null
      : `${lastTurn.id}:${awaitingResponse ? "user" : "response"}`;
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
  const rows = useMemo(() => {
    const list = buildMessageListRows(
      turns,
      modelChanges,
      showRunning,
      sessionSetups,
      branchDivider,
      hideInitialUserMessage,
    );
    // Keep the last answer in view when the step controls leave only a few lines.
    return embedded ? list.filter((row) => row.type !== "pad") : list;
  }, [
    embedded,
    branchDivider,
    hideInitialUserMessage,
    modelChanges,
    sessionSetups,
    showRunning,
    turns,
  ]);
  // The virtualizer measures the viewport after mounting. Rendering every row
  // before that measurement can block the first paint of a loaded transcript.
  const windowed = rows.length >= MESSAGE_LIST_VIRTUALIZE_MIN_ROWS;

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
      const turnIndexValue = artifactIndices?.[turnIndex];
      if (!turnIndexValue) return null;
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
              {...actions}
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
          {...actions}
        />
      ));

  return (
    <ChatLinkContext.Provider value={chatLinkValue}>
      <div
        className={`relative flex flex-1 flex-col overflow-hidden ${embedded ? "min-h-12 has-[nav]:min-h-16" : "min-h-0"}`}
      >
        <div className="relative min-h-0 flex-1 overflow-hidden">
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
                onKeyDown={(event) =>
                  navigation.handleKeyDown(event.key, event.shiftKey)
                }
                onPointerDown={navigation.beginPointerScroll}
                onPointerUp={navigation.endPointerScroll}
                onPointerCancel={navigation.endPointerScroll}
                onTouchStart={navigation.beginPointerScroll}
                onTouchEnd={navigation.endPointerScroll}
                onTouchCancel={navigation.endPointerScroll}
                data-testid="message-list"
                aria-live="polite"
                // The stage remounts this list on every session entry. Fading
                // it in would briefly hide even a fully loaded transcript.
                className={`scrollbar-hide h-full min-h-0 flex-1 overflow-y-auto ${embedded ? "" : "animate-in fade-in duration-500"}`}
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
              className={
                embedded ? "px-5 pt-2 pb-1" : "px-3 pb-6 pt-5 sm:px-5 sm:pt-8"
              }
            >
              {/* Windowed rows are positioned absolutely, so padding on their own container would
                  not hold them off the edges. The width matches the composer below. */}
              <div
                data-slot="message-rows"
                className="relative mx-auto w-full max-w-[760px]"
                style={
                  windowed ? { height: virtualizer.getTotalSize() } : undefined
                }
              >
                <OperationNavigation.Provider value={navigateToOperation}>
                  {renderedRows}
                </OperationNavigation.Provider>
              </div>
            </div>
            {footer && (
              <div className="mx-auto w-full max-w-[760px] px-3 pb-4 sm:px-5">
                <OperationNavigation.Provider value={navigateToOperation}>
                  {footer}
                </OperationNavigation.Provider>
              </div>
            )}
          </TextEditContextMenu>
          {/* The thread dissolves at its lower edge instead of ending in a glyph sliced in half by
              whatever sits below it (the composer, the workflow step bar). The extra bottom
              padding above keeps a settled last line clear of the fade. */}
          <div
            aria-hidden="true"
            data-slot="transcript-fade"
            className={`pointer-events-none absolute inset-x-0 bottom-0 bg-gradient-to-t from-background to-transparent ${embedded ? "h-1" : "h-5"}`}
          />
        </div>
        <ConversationNavigator
          {...conversationNavigation}
          turns={turns}
          hideInitialUserMessage={hideInitialUserMessage}
          activeAnchorId={navigation.activeAnchorId}
          isAtTail={navigation.isAtTail}
          onNavigate={navigation.navigateToAnchor}
          onNavigateToTail={navigation.navigateToTail}
        />
      </div>
    </ChatLinkContext.Provider>
  );
}

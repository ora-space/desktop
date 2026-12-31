import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { IconChevronDown, IconChevronUp } from "@tabler/icons-react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import type { ChatTurn } from "@ora/chat";
import { Tooltip, TooltipContent, TooltipTrigger } from "@ora/ui";
import { ConversationPreviewMarkdown } from "./conversation-preview-markdown";
import type { ConversationAnchor } from "./conversation-navigation";
import { isWrittenByUser } from "./latest-operations";

export interface ConversationNavigationPresentation {
  /** Centers the rail in either the browser viewport or its nearest relative container. */
  placement?: "viewport" | "container";
  /** Minimum number of prompt/response anchors required before the rail appears. */
  minAnchors?: number;
}

interface ConversationNavigatorProps extends ConversationNavigationPresentation {
  /** Full-chat turns; embedded callers can provide already-projected anchors instead. */
  turns?: ChatTurn[];
  hideInitialUserMessage?: boolean;
  /** Role-aware anchors rendered by the shared navigation skin. */
  anchors?: ConversationAnchor[];
  activeAnchorId: string | null;
  isAtTail: boolean;
  onNavigate: (anchorId: string) => void;
  onNavigateToTail: () => void;
}

interface AnchorPreview {
  anchorId: string;
  anchorLeft: number;
  anchorTop: number;
  left?: number;
  top?: number;
}

const PREVIEW_GAP_PX = 8;
const VIEWPORT_MARGIN_PX = 12;
const WHEEL_ANCHORS_PER_STEP = 1;
const TRACK_SHIFT_DURATION_MS = 240;
const NEW_ANCHOR_DURATION_MS = 180;
const NAVIGATION_OVERLAY_SURFACE_CLASS =
  "rounded-md border border-border/70 bg-popover text-popover-foreground shadow-lg shadow-black/10 ring-1 ring-black/5 dark:border-white/10 dark:shadow-black/45 dark:ring-white/10 [&_[data-base-ui-tooltip-arrow]]:bg-popover [&_[data-base-ui-tooltip-arrow]]:fill-popover";
const ANCHOR_WIDTH = {
  user: "28%",
  assistant: "46%",
  emphasized: "58%",
} as const;

/** Renders a Grok-style minimap with separate beats for prompts and responses. */
export function ConversationNavigator({
  turns,
  anchors: providedAnchors,
  activeAnchorId,
  isAtTail,
  onNavigate,
  onNavigateToTail,
  placement = "viewport",
  minAnchors = 3,
  hideInitialUserMessage = false,
}: ConversationNavigatorProps) {
  const { t } = useTranslation();
  const anchorListRef = useRef<HTMLDivElement>(null);
  const anchorTrackRef = useRef<HTMLDivElement>(null);
  const previewRef = useRef<HTMLDivElement>(null);
  const pointerPositionRef = useRef<{ y: number } | null>(null);
  const previewSyncFrameRef = useRef<number | null>(null);
  const previousAnchorCountRef = useRef<number | null>(null);
  const previousTrackHeightRef = useRef(0);
  const [preview, setPreview] = useState<AnchorPreview | null>(null);
  const [previousControlHovered, setPreviousControlHovered] = useState(false);
  const [nextControlHovered, setNextControlHovered] = useState(false);
  const anchors = useMemo(
    () =>
      providedAnchors ??
      conversationAnchors(turns ?? [], hideInitialUserMessage),
    [providedAnchors, turns, hideInitialUserMessage],
  );
  const matchedActiveIndex = anchors.findIndex(
    (anchor) => anchor.id === activeAnchorId,
  );
  const activeIndex =
    matchedActiveIndex >= 0
      ? matchedActiveIndex
      : Math.max(0, anchors.length - 1);
  // max-h-48 fits twelve h-4 ticks. Keep another viewport on each side.
  const windowed = placement === "container" && anchors.length > 36;
  const [firstVisible, setFirstVisible] = useState(activeIndex);
  const focusedTick = useRef<Element | null>(null);
  const moveWindow = useCallback((index: number) => {
    const focus = document.activeElement;
    focusedTick.current = anchorTrackRef.current?.contains(focus)
      ? focus
      : null;
    setFirstVisible(index);
  }, []);
  const start = windowed
    ? Math.min(Math.max(0, firstVisible - 12), anchors.length - 36)
    : 0;
  const end = windowed ? start + 36 : anchors.length;
  useLayoutEffect(() => {
    const previous = focusedTick.current;
    focusedTick.current = null;
    // Only restore focus if this window change removed the focused button.
    if (
      !previous ||
      previous.isConnected ||
      document.activeElement !== document.body
    )
      return;
    const ticks = anchorTrackRef.current?.querySelectorAll<HTMLButtonElement>(
      "[data-conversation-tick]",
    );
    ticks?.[Math.min(firstVisible - start, end - start - 1)]?.focus({
      preventScroll: true,
    });
  }, [firstVisible, start, end]);

  const visible = useMemo(
    () =>
      anchors
        .slice(start, end)
        .map((anchor) =>
          "turn" in anchor ? projectAnchor(anchor, t) : anchor,
        ),
    [anchors, start, end, t],
  );
  const previewAnchorId = preview?.anchorId ?? null;
  const previewAnchor = visible.find((anchor) => anchor.id === previewAnchorId);
  const lastGeneratedAnchorId = anchors.at(-1)?.id;

  /** Positions the preview beside the actual tick while keeping it inside the viewport. */
  const showPreview = useCallback((anchorId: string, target: HTMLElement) => {
    const bounds = target.getBoundingClientRect();
    const anchorTop = bounds.top + bounds.height / 2;
    setPreview((current) => {
      if (
        current?.anchorId === anchorId &&
        current.anchorLeft === bounds.left &&
        current.anchorTop === anchorTop
      ) {
        return current;
      }
      return {
        anchorId,
        anchorLeft: bounds.left,
        anchorTop,
        left: current?.left,
        top: current?.top,
      };
    });
  }, []);

  /** Re-resolves the tick beneath a stationary pointer after the scroll track moves. */
  const syncPreviewWithPointer = useCallback(() => {
    if (!anchorListRef.current || !pointerPositionRef.current) {
      setPreview(null);
      return;
    }
    if (previewSyncFrameRef.current !== null)
      window.cancelAnimationFrame(previewSyncFrameRef.current);
    previewSyncFrameRef.current = window.requestAnimationFrame(() => {
      previewSyncFrameRef.current = null;
      const list = anchorListRef.current;
      const pointer = pointerPositionRef.current;
      if (!list || !pointer) {
        setPreview(null);
        return;
      }

      const hoveredTick = Array.from(
        list.querySelectorAll<HTMLElement>("[data-conversation-tick]"),
      ).find((tick) => {
        const bounds = tick.getBoundingClientRect();
        return pointer.y >= bounds.top && pointer.y < bounds.bottom;
      });
      const anchorId = hoveredTick?.dataset.conversationAnchorId;
      if (hoveredTick && anchorId) showPreview(anchorId, hoveredTick);
      else setPreview(null);
    });
  }, [showPreview]);

  useLayoutEffect(() => {
    const list = anchorListRef.current;
    const track = anchorTrackRef.current;
    const activeButton = anchorListRef.current?.querySelector<HTMLElement>(
      '[aria-current="location"]',
    );
    if (!list || !track) return;

    // A jump can target a tick outside the mounted range. Move only the rail.
    if (
      windowed &&
      matchedActiveIndex >= 0 &&
      (!activeButton || previousAnchorCountRef.current === null)
    ) {
      const height = track.scrollHeight / anchors.length;
      list.scrollTop = Math.max(
        0,
        (matchedActiveIndex + 1) * height - list.clientHeight,
      );
      if (!activeButton) moveWindow(matchedActiveIndex);
    }
    const previousCount = previousAnchorCountRef.current;
    const addedCount =
      previousCount === null ? 0 : Math.max(0, anchors.length - previousCount);
    const previousHeight = previousTrackHeightRef.current;
    const trackHeight = track.scrollHeight;
    const reduceMotion = window.matchMedia(
      "(prefers-reduced-motion: reduce)",
    ).matches;

    if (addedCount > 0 && activeAnchorId === lastGeneratedAnchorId) {
      const overflows = list.scrollHeight > list.clientHeight;
      if (overflows) {
        list.scrollTop = list.scrollHeight - list.clientHeight;
        const shift = Math.max(0, trackHeight - previousHeight);
        if (!reduceMotion && shift > 0 && typeof track.animate === "function") {
          track.animate(
            [
              { transform: `translateY(${shift}px)` },
              { transform: "translateY(0)" },
            ],
            {
              duration: TRACK_SHIFT_DURATION_MS,
              easing: "cubic-bezier(0.22, 1, 0.36, 1)",
            },
          );
        }
      } else if (
        activeButton &&
        typeof activeButton.scrollIntoView === "function"
      ) {
        activeButton.scrollIntoView({
          block: "nearest",
          behavior: reduceMotion ? "auto" : "smooth",
        });
      }

      if (!reduceMotion) {
        const newButtons = Array.from(
          track.querySelectorAll<HTMLElement>("[data-conversation-tick]"),
        ).slice(-addedCount);
        for (const button of newButtons) {
          if (typeof button.animate !== "function") continue;
          button.animate(
            [
              { opacity: 0, transform: "translateY(3px)" },
              { opacity: 1, transform: "translateY(0)" },
            ],
            { duration: NEW_ANCHOR_DURATION_MS, easing: "ease-out" },
          );
        }
      }
    } else if (
      activeButton &&
      typeof activeButton.scrollIntoView === "function"
    ) {
      activeButton.scrollIntoView({
        block: "nearest",
        behavior: reduceMotion ? "auto" : "smooth",
      });
    }

    previousAnchorCountRef.current = anchors.length;
    previousTrackHeightRef.current = trackHeight;
  }, [
    activeAnchorId,
    anchors.length,
    lastGeneratedAnchorId,
    windowed,
    matchedActiveIndex,
    moveWindow,
  ]);

  const showRail = anchors.length >= minAnchors;
  useLayoutEffect(() => {
    const list = anchorListRef.current;
    if (
      placement !== "container" ||
      !showRail ||
      !list ||
      typeof ResizeObserver === "undefined"
    )
      return;

    // A growing composer can shrink the rail without changing the active
    // anchor. Scroll only the tick list, never the surrounding transcript.
    let height = list.clientHeight;
    const observer = new ResizeObserver(() => {
      const previous = height;
      height = list.clientHeight;
      if (!height || height >= previous) return;
      const tick = list.querySelector<HTMLElement>('[aria-current="location"]');
      if (!tick) return;
      const top = tick.offsetTop;
      const bottom = top + tick.offsetHeight;
      if (top < list.scrollTop) list.scrollTop = top;
      else if (bottom > list.scrollTop + height)
        list.scrollTop = bottom - height;
    });
    observer.observe(list);
    return () => observer.disconnect();
  }, [placement, showRail]);

  useEffect(() => {
    const list = anchorListRef.current;
    if (!list) return;
    const handleWheel = (event: WheelEvent) => {
      if (list.scrollHeight <= list.clientHeight || event.deltaY === 0) return;
      event.preventDefault();
      event.stopPropagation();
      const anchorHeight =
        list.querySelector<HTMLElement>("[data-conversation-tick]")
          ?.offsetHeight ?? 0;
      const maxStep =
        anchorHeight > 0
          ? anchorHeight * WHEEL_ANCHORS_PER_STEP
          : list.clientHeight / 4;
      const previousScrollTop = list.scrollTop;
      list.scrollTop += Math.max(-maxStep, Math.min(maxStep, event.deltaY));
      if (list.scrollTop !== previousScrollTop) syncPreviewWithPointer();
    };
    list.addEventListener("wheel", handleWheel, { passive: false });
    return () => {
      list.removeEventListener("wheel", handleWheel);
      if (previewSyncFrameRef.current !== null)
        window.cancelAnimationFrame(previewSyncFrameRef.current);
    };
  }, [anchors.length, syncPreviewWithPointer]);

  useLayoutEffect(() => {
    const element = previewRef.current;
    if (!preview || !element) return;
    const bounds = element.getBoundingClientRect();
    const halfHeight = bounds.height / 2;
    const left = Math.max(
      VIEWPORT_MARGIN_PX,
      preview.anchorLeft - PREVIEW_GAP_PX - bounds.width,
    );
    const top = Math.min(
      window.innerHeight - VIEWPORT_MARGIN_PX - halfHeight,
      Math.max(VIEWPORT_MARGIN_PX + halfHeight, preview.anchorTop),
    );
    setPreview((current) => {
      if (current !== preview || (current.left === left && current.top === top))
        return current;
      return { ...current, left, top };
    });
  }, [preview]);

  if (!showRail) return null;

  const isAtLastAnchor = activeIndex === anchors.length - 1;
  const isAtNavigationEnd = isAtLastAnchor && isAtTail;

  /** Moves through prompts and responses in the same order as the visible anchor track. */
  const navigateByAnchor = (offset: -1 | 1) => {
    const nextAnchor = anchors[activeIndex + offset];
    if (nextAnchor) {
      onNavigate(nextAnchor.id);
      return;
    }
    // The final response can become active before its trailing content reaches the
    // viewport bottom. A second downward action should finish that journey.
    if (offset === 1 && !isAtTail) onNavigateToTail();
  };

  return (
    <>
      {/* Centered in the window but, without an own horizontal position, at the end of this line:
          a panel beside the conversation must not lie under it. The line ends a little before the
          edge unless that would push the rail over the text of a narrow conversation. */}
      <div className="flex justify-end pr-[clamp(0px,calc((100%-800px)/2),6px)]">
        <nav
          aria-label={t("chat.historyNavigation")}
          className={
            placement === "container"
              ? "group/history-nav pointer-events-none absolute right-0 top-1/2 z-20 flex max-h-full -translate-y-1/2 flex-col"
              : "group/history-nav pointer-events-none fixed top-1/2 z-20 hidden -translate-y-1/2 sm:block"
          }
        >
          <div className="pointer-events-auto relative flex min-h-0 w-7 flex-col items-center">
            <Tooltip open={activeIndex === 0 && previousControlHovered}>
              <TooltipTrigger
                render={
                  <span
                    className="mb-px inline-flex size-6 shrink-0"
                    onMouseEnter={() => setPreviousControlHovered(true)}
                    onMouseLeave={() => setPreviousControlHovered(false)}
                  />
                }
              >
                <button
                  type="button"
                  aria-label={
                    activeIndex === 0
                      ? t("chat.firstMessageReached")
                      : t("chat.previousMessage")
                  }
                  disabled={activeIndex === 0}
                  onClick={() => navigateByAnchor(-1)}
                  className="flex size-6 cursor-pointer items-center justify-center rounded-md text-muted-foreground opacity-0 outline-none transition-[color,background-color,opacity] duration-150 group-hover/history-nav:opacity-100 group-focus-within/history-nav:opacity-100 hover:bg-muted/70 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-default disabled:text-muted-foreground/35"
                >
                  <IconChevronUp className="size-3.5" />
                </button>
              </TooltipTrigger>
              <TooltipContent
                side="left"
                className={NAVIGATION_OVERLAY_SURFACE_CLASS}
              >
                {t("chat.firstMessageReached")}
              </TooltipContent>
            </Tooltip>

            <div
              ref={anchorListRef}
              data-testid="conversation-anchor-list"
              onMouseMove={(event) => {
                pointerPositionRef.current = { y: event.clientY };
              }}
              onMouseLeave={() => {
                pointerPositionRef.current = null;
                setPreview(null);
              }}
              onScroll={(event) => {
                const track = anchorTrackRef.current;
                if (windowed && track?.scrollHeight) {
                  moveWindow(
                    Math.floor(
                      (event.currentTarget.scrollTop * anchors.length) /
                        track.scrollHeight,
                    ),
                  );
                }
                syncPreviewWithPointer();
              }}
              className="scrollbar-hide relative max-h-48 overflow-y-auto overscroll-contain py-px"
            >
              <div
                ref={anchorTrackRef}
                data-testid="conversation-anchor-track"
                style={
                  windowed
                    ? {
                        paddingTop: `calc(var(--spacing) * ${start * 4})`,
                        paddingBottom: `calc(var(--spacing) * ${(anchors.length - end) * 4})`,
                        overflowAnchor: "none",
                      }
                    : undefined
                }
                className="flex flex-col items-end"
              >
                {visible.map((anchor) => {
                  const active = anchor.id === activeAnchorId;
                  const previewed = anchor.id === previewAnchorId;
                  const baseWidth = ANCHOR_WIDTH[anchor.role];

                  return (
                    <button
                      key={anchor.id}
                      type="button"
                      aria-label={t("chat.jumpToAnchor", {
                        label: anchor.label,
                        message: anchor.summary,
                      })}
                      aria-current={active ? "location" : undefined}
                      onMouseEnter={(event) => {
                        pointerPositionRef.current = { y: event.clientY };
                        showPreview(anchor.id, event.currentTarget);
                      }}
                      onFocus={(event) =>
                        showPreview(anchor.id, event.currentTarget)
                      }
                      onBlur={() => setPreview(null)}
                      onClick={() => onNavigate(anchor.id)}
                      data-conversation-tick
                      data-conversation-anchor-id={anchor.id}
                      className="group/tick relative flex h-4 w-7 shrink-0 cursor-pointer items-center justify-end rounded-md pr-1 outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      <span
                        aria-hidden="true"
                        className={`h-px origin-right rounded-full transition-[width,background-color,opacity] duration-200 ease-out motion-reduce:transition-none ${active ? "bg-foreground/85" : anchor.role === "user" ? "bg-muted-foreground/65" : "bg-muted-foreground/45 group-hover/tick:bg-foreground/70"}`}
                        style={{
                          width:
                            active || previewed
                              ? ANCHOR_WIDTH.emphasized
                              : baseWidth,
                          opacity:
                            previewAnchorId === null || previewed ? 1 : 0.72,
                        }}
                      />
                    </button>
                  );
                })}
              </div>
            </div>

            <Tooltip open={isAtLastAnchor && nextControlHovered}>
              <TooltipTrigger
                render={
                  <span
                    className="mt-px inline-flex size-6 shrink-0"
                    onMouseEnter={() => setNextControlHovered(true)}
                    onMouseLeave={() => setNextControlHovered(false)}
                  />
                }
              >
                <button
                  type="button"
                  aria-label={
                    isAtNavigationEnd
                      ? t("chat.conversationBottomReached")
                      : isAtLastAnchor
                        ? t("chat.scrollToBottom")
                        : t("chat.nextMessage")
                  }
                  disabled={isAtNavigationEnd}
                  onClick={() => navigateByAnchor(1)}
                  className="flex size-6 cursor-pointer items-center justify-center rounded-md text-muted-foreground opacity-0 outline-none transition-[color,background-color,opacity] duration-150 group-hover/history-nav:opacity-100 group-focus-within/history-nav:opacity-100 hover:bg-muted/70 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-default disabled:text-muted-foreground/35"
                >
                  <IconChevronDown className="size-3.5" />
                </button>
              </TooltipTrigger>
              <TooltipContent
                side="left"
                className={NAVIGATION_OVERLAY_SURFACE_CLASS}
              >
                <span className="grid">
                  {/* Invisible copies keep the overlay's footprint stable while the
                  visible label changes, so the positioner has nothing to reflow. */}
                  <span
                    aria-hidden="true"
                    className="invisible col-start-1 row-start-1"
                  >
                    {t("chat.scrollToBottom")}
                  </span>
                  <span
                    aria-hidden="true"
                    className="invisible col-start-1 row-start-1"
                  >
                    {t("chat.conversationBottomReached")}
                  </span>
                  <span
                    key={isAtNavigationEnd ? "reached" : "action"}
                    data-testid="conversation-navigation-end-hint"
                    className="col-start-1 row-start-1 animate-in fade-in-0 duration-300 ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:animate-none"
                  >
                    {isAtNavigationEnd
                      ? t("chat.conversationBottomReached")
                      : t("chat.scrollToBottom")}
                  </span>
                </span>
              </TooltipContent>
            </Tooltip>
          </div>
        </nav>
      </div>
      {preview &&
        previewAnchor &&
        createPortal(
          <div
            ref={previewRef}
            data-testid="conversation-anchor-preview"
            className={`pointer-events-none fixed z-30 w-56 max-w-[calc(100vw-var(--spacing)*6)] -translate-y-1/2 p-3 text-left ${NAVIGATION_OVERLAY_SURFACE_CLASS} ${preview.left === undefined ? "invisible" : "animate-preview-fade-in motion-reduce:animate-none"}`}
            style={{
              left: preview.left ?? preview.anchorLeft,
              top: preview.top ?? preview.anchorTop,
            }}
          >
            {previewAnchor.role === "assistant" && (
              <p className="mb-1 text-[11px] text-muted-foreground">Ora</p>
            )}
            <ConversationPreviewMarkdown content={previewAnchor.preview} />
          </div>,
          document.body,
        )}
    </>
  );
}

interface TurnAnchor {
  id: string;
  turn: ChatTurn;
  number: number;
  role: ConversationAnchor["role"];
}

/** Keep navigation order independent of which previews are mounted. */
function conversationAnchors(
  turns: ChatTurn[],
  hideInitialUserMessage: boolean,
): TurnAnchor[] {
  const anchors: TurnAnchor[] = [];
  turns.forEach((turn, index) => {
    const number = index + 1;
    // A turn that Ora started has nothing the user wrote, so only its response is a stop.
    if ((!hideInitialUserMessage || index > 0) && isWrittenByUser(turn)) {
      anchors.push({ id: `${turn.id}:user`, turn, number, role: "user" });
    }
    if (turn.items.length || turn.status !== "streaming") {
      anchors.push({
        id: `${turn.id}:response`,
        turn,
        number,
        role: "assistant",
      });
    }
  });
  return anchors;
}

function projectAnchor(
  { id, turn, role, number }: TurnAnchor,
  t: ReturnType<typeof useTranslation>["t"],
): ConversationAnchor {
  const user = role === "user";
  const fallback = user
    ? t("chat.untitledTurn", { index: number })
    : t("chat.assistantReplied");
  const preview = user
    ? previewMessage(turn.userMessage.content, fallback)
    : responsePreview(turn, fallback);
  return {
    id,
    role,
    preview,
    label: user
      ? t("chat.userAnchorLabel", { index: number })
      : t("chat.responseAnchorLabel", { index: number }),
    summary: summarizeMessage(preview, fallback),
  };
}

/** Chooses the latest readable Agent activity for the response preview. */
function responsePreview(turn: ChatTurn, fallback: string): string {
  for (let index = turn.items.length - 1; index >= 0; index--) {
    const item = turn.items[index]!;
    switch (item.kind) {
      case "message":
      case "thought":
        return previewMessage(item.content, fallback);
      case "toolCall":
        return item.title;
      case "plan":
        return item.entries.at(-1)?.content ?? fallback;
      case "content":
        return item.content.type === "resource_link"
          ? (item.content.title ?? item.content.name)
          : fallback;
    }
  }
  return fallback;
}

/** Preserves Markdown structure while replacing blank messages with a readable fallback. */
function previewMessage(content: string, fallback: string): string {
  const trimmed = content.trim();
  return trimmed || fallback;
}

/** Reduces multiline content to one useful navigation label. */
function summarizeMessage(content: string, fallback: string): string {
  const normalized = content.replace(/\s+/g, " ").trim();
  return normalized || fallback;
}

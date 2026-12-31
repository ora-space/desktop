import {
  useCallback,
  useLayoutEffect,
  useRef,
  useState,
  type RefObject,
} from "react";

const NAVIGATION_TOP_OFFSET_PX = 12;
const TAIL_PROXIMITY_PX = 24;
const NAVIGATION_ARRIVAL_TOLERANCE_PX = 1;

/** Stable role-aware item used by both the full chat and embedded node views. */
export interface ConversationAnchor {
  id: string;
  label: string;
  preview: string;
  summary: string;
  role: "user" | "assistant";
}

export interface ConversationNavigationOptions {
  /** Scroll viewport containing elements marked with `data-conversation-anchor`. */
  scrollRef: RefObject<HTMLDivElement | null>;
  /** Optional content wrapper used to keep the live tail stable after Markdown layout. */
  contentRef?: RefObject<HTMLDivElement | null>;
  /** Stable key for a new user turn; assistant streaming updates should not reset reading position. */
  followTailKey: string;
  /** Last anchor currently represented by the projection. */
  lastAnchorId: string | null;
  /**
   * Windowed lists must scroll the virtualizer before the anchor node exists.
   * Called synchronously at the start of a navigator jump.
   */
  ensureAnchorMounted?: (anchorId: string) => void;
}

export interface ConversationNavigationResult {
  activeAnchorId: string | null;
  isAtTail: boolean;
  handleScroll: () => void;
  handleWheel: (deltaY: number) => void;
  /** Records a key press that scrolls the viewport away from the tail (PageUp, ArrowUp, Home, Shift+Space). */
  handleKeyDown: (key: string, shiftKey: boolean) => void;
  beginPointerScroll: () => void;
  endPointerScroll: () => void;
  navigateToAnchor: (anchorId: string) => void;
  navigateToTail: () => void;
  pauseFollowing: () => void;
}

/**
 * Shares tail-following, manual-scroll detection, anchor jumps, and focus
 * highlighting between the full conversation and embedded node sessions.
 */
export function useConversationNavigation({
  scrollRef,
  contentRef,
  followTailKey,
  lastAnchorId,
  ensureAnchorMounted,
}: ConversationNavigationOptions): ConversationNavigationResult {
  const followTailRef = useRef(true);
  const pointerScrollRef = useRef(false);
  // Scroll events alone cannot tell a reader's keyboard scroll from the component's own tail
  // correction, so the latest keyboard scroll direction is remembered until another gesture
  // replaces it or the component writes the tail position itself.
  const keyboardScrollRef = useRef(false);
  const pendingNavigationRef = useRef<{ scrollTop: number } | null>(null);
  const [isAtTail, setIsAtTail] = useState(true);
  const [navigation, setNavigation] = useState<{
    activeAnchorId: string | null;
    lastAnchorId: string | null;
  }>({
    activeAnchorId: lastAnchorId,
    lastAnchorId,
  });
  const activeAnchorId =
    navigation.lastAnchorId === lastAnchorId
      ? navigation.activeAnchorId
      : lastAnchorId;

  const cancelPendingNavigation = useCallback(() => {
    pendingNavigationRef.current = null;
  }, []);

  const pauseFollowing = useCallback(() => {
    cancelPendingNavigation();
    keyboardScrollRef.current = false;
    followTailRef.current = false;
  }, [cancelPendingNavigation]);

  const handleScroll = useCallback(() => {
    const element = scrollRef.current;
    if (!element) return;

    const nextIsAtTail =
      element.scrollHeight - element.scrollTop - element.clientHeight <
      TAIL_PROXIMITY_PX;
    setIsAtTail(nextIsAtTail);
    const pendingNavigation = pendingNavigationRef.current;
    if (pendingNavigation) {
      const maximumScrollTop = Math.max(
        0,
        element.scrollHeight - element.clientHeight,
      );
      const destination = Math.min(
        pendingNavigation.scrollTop,
        maximumScrollTop,
      );
      if (
        Math.abs(element.scrollTop - destination) <=
        NAVIGATION_ARRIVAL_TOLERANCE_PX
      ) {
        pendingNavigationRef.current = null;
      }
      return;
    }

    if (nextIsAtTail) {
      followTailRef.current = true;
    } else if (pointerScrollRef.current || keyboardScrollRef.current) {
      followTailRef.current = false;
    }
    const nextAnchorId = findActiveAnchorId(element);
    setNavigation((current) =>
      current.activeAnchorId === nextAnchorId &&
      current.lastAnchorId === lastAnchorId
        ? current
        : { activeAnchorId: nextAnchorId, lastAnchorId },
    );
  }, [lastAnchorId, scrollRef]);

  const handleWheel = useCallback(
    (deltaY: number) => {
      cancelPendingNavigation();
      keyboardScrollRef.current = false;
      if (deltaY < 0) followTailRef.current = false;
    },
    [cancelPendingNavigation],
  );

  const handleKeyDown = useCallback(
    (key: string, shiftKey: boolean) => {
      // Browsers animate PageUp/PageDown over several frames, and the first frames of a page up
      // can still sit inside the tail proximity. Keep the keyboard gesture recorded until the
      // reader starts another gesture (wheel, pointer, or a downward key), so the intermediate
      // near-tail frames cannot re-arm tail following mid-scroll.
      const scrollsUp =
        key === "PageUp" ||
        key === "ArrowUp" ||
        key === "Home" ||
        (key === " " && shiftKey);
      const scrollsDown =
        key === "PageDown" ||
        key === "ArrowDown" ||
        key === "End" ||
        (key === " " && !shiftKey);
      if (!scrollsUp && !scrollsDown) return;
      cancelPendingNavigation();
      keyboardScrollRef.current = scrollsUp;
    },
    [cancelPendingNavigation],
  );

  const beginPointerScroll = useCallback(() => {
    cancelPendingNavigation();
    keyboardScrollRef.current = false;
    pointerScrollRef.current = true;
  }, [cancelPendingNavigation]);

  const endPointerScroll = useCallback(() => {
    pointerScrollRef.current = false;
  }, []);

  useLayoutEffect(() => {
    followTailRef.current = true;
    keyboardScrollRef.current = false;
    const element = scrollRef.current;
    if (!element) return;
    element.style.scrollBehavior = "auto";
    element.scrollTop = element.scrollHeight;
  }, [followTailKey, scrollRef]);

  // Both the rendered content and the viewport itself change what "the tail" means: streaming
  // grows the content, while a surface pinned above the composer (the workflow step card) takes
  // height away from the viewport. Observing only the content left a reader parked on the tail
  // with the newest lines pushed below the fold — and out from behind that surface — whenever the
  // viewport shrank, so the viewport is observed here too.
  useLayoutEffect(() => {
    const content = contentRef?.current;
    const viewport = scrollRef.current;
    if (typeof ResizeObserver === "undefined") return;
    if (!content && !viewport) return;
    const observer = new ResizeObserver(() => {
      const element = scrollRef.current;
      if (!element) return;
      if (followTailRef.current) {
        // This write is ours, not a reader gesture that arrived late.
        keyboardScrollRef.current = false;
        element.scrollTop = element.scrollHeight;
      }
      // A resize never fires a scroll event on its own, so the tail state the navigator renders
      // from has to be refreshed here as well.
      setIsAtTail(
        element.scrollHeight - element.scrollTop - element.clientHeight <
          TAIL_PROXIMITY_PX,
      );
    });
    if (content) observer.observe(content);
    if (viewport) observer.observe(viewport);
    return () => observer.disconnect();
  }, [contentRef, scrollRef]);

  const navigateToAnchor = useCallback(
    (anchorId: string) => {
      const element = scrollRef.current;
      if (!element) return;
      ensureAnchorMounted?.(anchorId);
      const jump = () => {
        const anchor = Array.from(
          element.querySelectorAll<HTMLElement>("[data-conversation-anchor]"),
        ).find(
          (candidate) => candidate.dataset.conversationAnchor === anchorId,
        );
        if (!anchor) return false;

        keyboardScrollRef.current = false;
        followTailRef.current = false;
        const top = Math.max(
          0,
          anchorScrollOffset(element, anchor) - NAVIGATION_TOP_OFFSET_PX,
        );
        pendingNavigationRef.current = { scrollTop: top };
        setNavigation({ activeAnchorId: anchorId, lastAnchorId });
        const reduceMotion = window.matchMedia(
          "(prefers-reduced-motion: reduce)",
        ).matches;
        const behavior = reduceMotion ? "auto" : "smooth";
        if (typeof element.scrollTo === "function")
          element.scrollTo({ top, behavior });
        else element.scrollTop = top;
        highlightConversationAnchor(anchor, reduceMotion);
        return true;
      };
      if (jump()) return;
      // The virtualizer commits the target row on the next frame.
      requestAnimationFrame(() => {
        if (!jump())
          requestAnimationFrame(() => {
            jump();
          });
      });
    },
    [ensureAnchorMounted, lastAnchorId, scrollRef],
  );

  const navigateToTail = useCallback(() => {
    const element = scrollRef.current;
    if (!element) return;
    followTailRef.current = true;
    keyboardScrollRef.current = false;
    pendingNavigationRef.current = { scrollTop: element.scrollHeight };
    setNavigation({ activeAnchorId: lastAnchorId, lastAnchorId });
    const behavior = window.matchMedia("(prefers-reduced-motion: reduce)")
      .matches
      ? "auto"
      : "smooth";
    if (typeof element.scrollTo === "function")
      element.scrollTo({ top: element.scrollHeight, behavior });
    else element.scrollTop = element.scrollHeight;
  }, [lastAnchorId, scrollRef]);

  return {
    activeAnchorId,
    isAtTail,
    handleScroll,
    handleWheel,
    handleKeyDown,
    beginPointerScroll,
    endPointerScroll,
    navigateToAnchor,
    navigateToTail,
    pauseFollowing,
  };
}

/** Finds the prompt or response aligned with the viewport-top reading line. */
function findActiveAnchorId(element: HTMLDivElement): string | null {
  const anchors = Array.from(
    element.querySelectorAll<HTMLElement>("[data-conversation-anchor]"),
  );
  if (anchors.length === 0) return null;
  if (
    element.scrollHeight - element.scrollTop - element.clientHeight <
    TAIL_PROXIMITY_PX
  ) {
    return anchors.at(-1)?.dataset.conversationAnchor ?? null;
  }

  const readingLine = element.scrollTop + NAVIGATION_TOP_OFFSET_PX;
  let activeAnchorId = anchors[0]?.dataset.conversationAnchor ?? null;
  for (const anchor of anchors) {
    if (anchorScrollOffset(element, anchor) > readingLine) break;
    activeAnchorId = anchor.dataset.conversationAnchor ?? activeAnchorId;
  }
  return activeAnchorId;
}

/** Scroll offset of an anchor even when it is `position: absolute` inside a virtualized list. */
function anchorScrollOffset(
  scrollParent: HTMLElement,
  anchor: HTMLElement,
): number {
  return (
    anchor.getBoundingClientRect().top -
    scrollParent.getBoundingClientRect().top +
    scrollParent.scrollTop
  );
}

/** Briefly outlines an anchor after a navigator jump. */
function highlightConversationAnchor(
  anchor: HTMLElement,
  reduceMotion: boolean,
): void {
  const outline = anchor.querySelector<HTMLElement>("[data-anchor-highlight]");
  if (!outline || typeof outline.animate !== "function") return;
  if (typeof outline.getAnimations === "function") {
    outline.getAnimations().forEach((animation) => animation.cancel());
  }
  // Opacity-only ring: avoids SVG stroke-dash partial draws that showed up as
  // "half outlines" on both the full chat and embedded node sessions.
  outline.animate(
    reduceMotion
      ? [{ opacity: 0.82 }, { opacity: 0 }]
      : [
          { opacity: 0, offset: 0 },
          { opacity: 0.95, offset: 0.08 },
          { opacity: 0.95, offset: 0.7 },
          { opacity: 0, offset: 1 },
        ],
    {
      duration: reduceMotion ? 250 : 2500,
      easing: "cubic-bezier(0.22, 1, 0.36, 1)",
    },
  );
}

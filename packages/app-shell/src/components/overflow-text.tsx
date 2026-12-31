import { useEffect, useRef, useState, type ReactNode } from "react";
import { cn, Tooltip, TooltipContent, TooltipTrigger } from "@ora/ui";

/**
 * Reports whether CSS currently hides part of the text, on one line or by clamping.
 *
 * Descendants count too: a child that truncates itself hides text without its parent overflowing.
 */
function isClipped(element: HTMLElement | null): boolean {
  return (
    element !== null &&
    [element, ...element.querySelectorAll("*")].some(
      ({ scrollWidth, clientWidth, scrollHeight, clientHeight }) =>
        scrollWidth > clientWidth || scrollHeight > clientHeight,
    )
  );
}

/**
 * Text that may be cut off by its container and reveals itself in full on hover.
 *
 * The tooltip opens only while something is actually hidden: repeating a name that is already
 * fully visible would cover its neighbours for nothing. The clipping is measured on each hover
 * because the available width changes with the window.
 */
export function OverflowText({
  text,
  lines = 1,
  className,
  keyboardReachable = false,
  children,
}: {
  /** The complete text, which the tooltip shows. */
  text: string;
  /** How many lines may show before the rest is cut off. */
  lines?: 1 | 2;
  className?: string;
  /**
   * Makes the text a tab stop while it is cut off, so focus reveals it too. For text the user has
   * to read before acting and that no focusable parent already shows in full.
   */
  keyboardReachable?: boolean;
  /** Replaces the visible text when parts of it truncate separately. */
  children?: ReactNode;
}) {
  const element = useRef<HTMLSpanElement>(null);
  const [open, setOpen] = useState(false);
  const [clipped, setClipped] = useState(false);

  // Unlike hover, a tab stop must exist before the user gets there, so track the clipping.
  useEffect(() => {
    const target = element.current;
    if (!keyboardReachable || target === null) return undefined;
    const observer = new ResizeObserver(() => setClipped(isClipped(target)));
    observer.observe(target);
    return () => observer.disconnect();
  }, [keyboardReachable, text]);

  return (
    <Tooltip
      open={open}
      onOpenChange={(next) => setOpen(next && isClipped(element.current))}
    >
      <TooltipTrigger
        render={
          <span
            ref={element}
            tabIndex={keyboardReachable && clipped ? 0 : undefined}
            className={cn(
              "min-w-0",
              lines === 1 ? "block truncate" : "line-clamp-2 break-words",
              keyboardReachable &&
                "rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring",
              className,
            )}
          />
        }
      >
        {children ?? text}
      </TooltipTrigger>
      <TooltipContent className="block max-w-80 text-left wrap-anywhere whitespace-normal">
        {text}
      </TooltipContent>
    </Tooltip>
  );
}

import { useRef, useState } from "react";
import { cn, Tooltip, TooltipContent, TooltipTrigger } from "@ora/ui";

/** Reports whether CSS currently hides part of the element's text, on one line or by clamping. */
function isClipped(element: HTMLElement | null): boolean {
  return (
    element !== null &&
    (element.scrollWidth > element.clientWidth ||
      element.scrollHeight > element.clientHeight)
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
}: {
  text: string;
  /** How many lines may show before the rest is cut off. */
  lines?: 1 | 2;
  className?: string;
}) {
  const element = useRef<HTMLSpanElement>(null);
  const [open, setOpen] = useState(false);

  return (
    <Tooltip
      open={open}
      onOpenChange={(next) => setOpen(next && isClipped(element.current))}
    >
      <TooltipTrigger
        render={
          <span
            ref={element}
            className={cn(
              "min-w-0",
              lines === 1 ? "block truncate" : "line-clamp-2 break-words",
              className,
            )}
          />
        }
      >
        {text}
      </TooltipTrigger>
      <TooltipContent className="max-w-80 whitespace-normal break-words text-left">
        {text}
      </TooltipContent>
    </Tooltip>
  );
}

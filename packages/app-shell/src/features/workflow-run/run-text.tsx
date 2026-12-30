import {
  useEffect,
  useId,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { useTranslation } from "react-i18next";
import { Button, cn } from "@ora/ui";
import { IconAlertTriangle, IconCheck, IconCopy } from "@tabler/icons-react";
import { RunMarkdown } from "./run-markdown";
import {
  TextEditContextMenu,
  selectElementContents,
  serializeSelectionPlainText,
  writeClipboardText,
} from "../editor/text-edit-context-menu";

const COPY_FEEDBACK_MS = 1600;

interface RunSelectableTextProps {
  children: ReactNode;
  className?: string;
  /** Names a scrollable block and makes it reachable by keyboard. */
  scrollLabel?: string;
}

/**
 * Run content the reader may select: drag, Ctrl/Cmd+C and the shared text menu.
 * The desktop shell is unselectable by default and hides the native menu, so
 * authored and Agent text opts in here instead of at each call site.
 */
export function RunSelectableText({
  children,
  className,
  scrollLabel,
}: RunSelectableTextProps) {
  const contentRef = useRef<HTMLDivElement>(null);
  // Opening the menu moves focus, so the selection is captured beforehand.
  const parkedTextRef = useRef("");
  const restoreSelectAllRef = useRef(false);
  const [hasSelection, setHasSelection] = useState(false);

  return (
    <TextEditContextMenu
      editable={false}
      hasSelection={hasSelection}
      onOpenChange={(open) => {
        if (open || !restoreSelectAllRef.current) {
          return;
        }
        restoreSelectAllRef.current = false;
        // Wait a frame so the menu's focus restoration does not clear it.
        requestAnimationFrame(() => selectContents(contentRef));
      }}
      trigger={
        <div
          ref={contentRef}
          data-selectable
          role={scrollLabel !== undefined ? "group" : undefined}
          aria-label={scrollLabel}
          tabIndex={scrollLabel !== undefined ? 0 : undefined}
          className={cn(
            "cursor-text outline-none focus-visible:ring-1 focus-visible:ring-ring",
            className,
          )}
          onKeyDown={
            scrollLabel !== undefined
              ? (event) => selectAllInside(event, contentRef)
              : undefined
          }
          onContextMenu={() => {
            parkedTextRef.current = serializeSelectionPlainText();
            setHasSelection(parkedTextRef.current.length > 0);
          }}
        />
      }
      onCut={() => undefined}
      onCopy={() => void writeClipboardText(parkedTextRef.current)}
      onPaste={() => undefined}
      onSelectAll={() => {
        restoreSelectAllRef.current = true;
        selectContents(contentRef);
      }}
    >
      {children}
    </TextEditContextMenu>
  );
}

function selectContents(ref: RefObject<HTMLDivElement | null>): void {
  if (ref.current !== null) {
    selectElementContents(ref.current);
  }
}

/** Keeps Ctrl/Cmd+A inside the focused block instead of the whole window. */
function selectAllInside(
  event: KeyboardEvent<HTMLDivElement>,
  ref: RefObject<HTMLDivElement | null>,
): void {
  if (
    (event.ctrlKey || event.metaKey) &&
    !event.altKey &&
    !event.shiftKey &&
    event.key.toLowerCase() === "a"
  ) {
    event.preventDefault();
    selectContents(ref);
  }
}

interface RunTextBlockProps {
  /** Field name: names the scroll area and the copy action. */
  label: string;
  text: string;
  /** Set to false where a surrounding heading already names the field. */
  showLabel?: boolean;
  labelClassName?: string;
  className?: string;
}

/**
 * Long run text shown in place: it scrolls instead of hiding behind a preview,
 * and the whole text can be copied from the label row. The copy action keeps
 * its space while hidden, so revealing it never moves or covers the text.
 */
export function RunTextBlock({
  label,
  text,
  showLabel = true,
  labelClassName,
  className,
}: RunTextBlockProps) {
  const empty = text.trim() === "";
  const copy = empty ? null : (
    <RunCopyButton
      text={text}
      field={label}
      className={showLabel ? undefined : "absolute right-1 top-1 z-10"}
    />
  );

  return (
    <div className="group/run-text relative min-w-0">
      {showLabel && (
        <div className="flex min-h-6 items-center justify-between gap-2">
          <p
            className={cn(
              "min-w-0 truncate text-[11px] text-muted-foreground",
              labelClassName,
            )}
          >
            {label}
          </p>
          {copy}
        </div>
      )}
      <RunSelectableText
        scrollLabel={label}
        className={cn(
          "max-h-40 overflow-y-auto whitespace-pre-wrap break-words",
          className,
          !showLabel && "pr-9",
        )}
      >
        {empty ? "—" : text}
      </RunSelectableText>
      {!showLabel && copy}
    </div>
  );
}

interface RunMarkdownBlockProps {
  /** Preview tall instructions without truncating the authored clipboard text. */
  collapsible?: boolean;
  /** Field name: names the block and the copy action. */
  label: string;
  text: string;
  labelClassName?: string;
  className?: string;
}

/**
 * Instruction-scale text rendered as Markdown, with the same label, copy and selection
 * chrome as `RunTextBlock`. Unlike the plain block it never scrolls inside itself: the
 * stage owns the scroll, so a long instruction reads as one continuous surface.
 */
export function RunMarkdownBlock({
  label,
  text,
  labelClassName,
  className,
  collapsible = false,
}: RunMarkdownBlockProps) {
  const empty = text.trim() === "";
  const { t } = useTranslation();
  const contentId = useId();
  const content = useRef<HTMLDivElement>(null);
  const [expanded, setExpanded] = useState(false);
  const [overflows, setOverflows] = useState(false);
  // Measure the full Markdown even when clipped. A short paragraph can wrap
  // into a long one when the inspector takes space from the stage.
  useEffect(() => {
    const element = content.current;
    if (!collapsible || !element || typeof ResizeObserver === "undefined")
      return;
    const observer = new ResizeObserver(([entry]) => {
      if (entry)
        setOverflows(
          entry.contentRect.height >
            4 * parseFloat(getComputedStyle(element).lineHeight),
        );
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [collapsible]);
  const canToggle = collapsible && overflows;

  return (
    <div className="group/run-text relative min-w-0">
      {/* Reserve the toggle's height even before the first measurement. */}
      <div
        className={cn(
          "flex items-center justify-between gap-2",
          collapsible ? "min-h-7" : "min-h-6",
        )}
      >
        <p
          className={cn(
            "min-w-0 truncate text-[11px] text-muted-foreground",
            labelClassName,
          )}
        >
          {label}
        </p>
        <div className="flex shrink-0 items-center gap-1">
          {canToggle && (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className="h-7 px-2 text-xs"
              aria-controls={contentId}
              aria-expanded={expanded}
              onClick={(event) => {
                event.stopPropagation();
                setExpanded((value) => !value);
              }}
            >
              {expanded
                ? t("workflowRun.theater.collapseInstruction")
                : t("workflowRun.theater.expandInstruction")}
            </Button>
          )}
          {!empty && <RunCopyButton text={text} field={label} />}
        </div>
      </div>
      <RunSelectableText
        scrollLabel={label}
        className={cn("break-words", className)}
      >
        <div
          id={contentId}
          className={cn(
            collapsible &&
              typeof ResizeObserver !== "undefined" &&
              !expanded &&
              "max-h-[4lh] overflow-clip leading-6",
            canToggle && !expanded && "mask-b-from-75%",
          )}
        >
          <div ref={content} className="flow-root leading-6">
            {empty ? (
              "—"
            ) : (
              <RunMarkdown text={text} folded={canToggle && !expanded} />
            )}
          </div>
        </div>
      </RunSelectableText>
    </div>
  );
}

/** Reveals on hover or focus of the enclosing `group/run-text`; always shown without hover. */
function RunCopyButton({
  text,
  field,
  className,
}: {
  text: string;
  field: string;
  className?: string;
}) {
  const { t } = useTranslation();
  const [feedback, setFeedback] = useState<"copied" | "failed">();
  useEffect(() => {
    if (feedback === undefined) {
      return;
    }
    const timer = window.setTimeout(
      () => setFeedback(undefined),
      COPY_FEEDBACK_MS,
    );
    return () => window.clearTimeout(timer);
  }, [feedback]);
  const label =
    feedback === "copied"
      ? t("workflowRun.text.copied")
      : feedback === "failed"
        ? t("workflowRun.text.copyFailed")
        : t("workflowRun.text.copy", { field });

  return (
    <Button
      type="button"
      variant="ghost"
      size="icon-xs"
      className={cn(
        "shrink-0 text-muted-foreground opacity-0 transition-opacity",
        "group-hover/run-text:opacity-100 group-focus-within/run-text:opacity-100",
        "[@media(hover:none)]:opacity-100",
        feedback !== undefined && "opacity-100",
        className,
      )}
      aria-label={label}
      title={label}
      onClick={async (event) => {
        const button = event.currentTarget;
        const ok = await writeClipboardText(text);
        // The synchronous clipboard path borrows focus for a temporary field.
        button.focus({ preventScroll: true });
        setFeedback(ok ? "copied" : "failed");
      }}
    >
      {feedback === "copied" ? (
        <IconCheck className="size-3.5 text-emerald-600" />
      ) : feedback === "failed" ? (
        <IconAlertTriangle className="size-3.5 text-destructive" />
      ) : (
        <IconCopy className="size-3.5" />
      )}
    </Button>
  );
}

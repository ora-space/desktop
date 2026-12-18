import { useId, useMemo, useState } from "react";
import { Button, cn } from "@ora/ui";
import { useTranslation } from "react-i18next";

/**
 * Upper bounds for the raw preview shown in place of a skipped inline diff. They keep the
 * rendered text node and the slicing work small even when a single write is megabytes long.
 */
const MAX_PREVIEW_LINES = 200;
const MAX_PREVIEW_CHARS = 20_000;

/** Which side of the write a preview section shows. */
type PreviewSide = "before" | "after";

interface BoundedPreview {
  text: string;
  truncated: boolean;
}

/**
 * Slices a bounded head of `text` by character and line budget, scanning only until the
 * first budget breach instead of splitting the whole string: an oversized write can be
 * megabytes, and materializing every line just to render the first screenful is what this
 * view avoids. A line that crosses the character budget renders partially rather than
 * disappearing, so leading blank lines cannot starve a long minified line out of the preview.
 */
function boundPreviewText(text: string): BoundedPreview {
  const charLimit = Math.min(text.length, MAX_PREVIEW_CHARS);
  let end = 0;
  let lines = 0;
  while (end < charLimit && lines < MAX_PREVIEW_LINES) {
    if (text.charCodeAt(end) === 10) lines += 1;
    end += 1;
  }
  // Never cut between a high and a low surrogate, which would render a replacement glyph.
  const lastCodeUnit = text.charCodeAt(end - 1);
  const nextCodeUnit = text.charCodeAt(end);
  if (
    lastCodeUnit >= 0xd800 &&
    lastCodeUnit <= 0xdbff &&
    nextCodeUnit >= 0xdc00 &&
    nextCodeUnit <= 0xdfff
  ) {
    end -= 1;
  }
  return { text: text.slice(0, end), truncated: end < text.length };
}

interface OversizedDiffPreviewProps {
  oldText: string;
  newText: string;
  /** Optional scroll-height constraint for compact embedded timelines. */
  maxHeightClassName?: string;
}

/**
 * Keeps an oversized write readable when the inline diff is skipped: each side shows a bounded
 * head of the raw content, and the copy control hands over the complete side on demand so the
 * user never has to reopen the session or switch views to see what was written.
 */
export function OversizedDiffPreview({
  oldText,
  newText,
  maxHeightClassName,
}: OversizedDiffPreviewProps) {
  // Standalone chat blocks render without a caller constraint, so bound the preview height
  // here rather than letting two hundred lines stretch a tool-call block down the transcript.
  const previewHeightClassName = maxHeightClassName ?? "max-h-72";
  return (
    <div className="divide-y divide-border/60">
      {oldText.length > 0 && (
        <PreviewSection
          side="before"
          text={oldText}
          maxHeightClassName={previewHeightClassName}
        />
      )}
      <PreviewSection
        side="after"
        text={newText}
        maxHeightClassName={previewHeightClassName}
      />
    </div>
  );
}

/** Renders one bounded side of the write with a copy control for its complete content. */
function PreviewSection({
  side,
  text,
  maxHeightClassName,
}: {
  side: PreviewSide;
  text: string;
  maxHeightClassName?: string;
}) {
  const { t } = useTranslation();
  const labelId = useId();
  // The feedback remembers which text it belongs to: a `tool_call_update` can replace this
  // block's content, and a stale "Copied" would then vouch for text that is no longer on the
  // clipboard. Drop the feedback as soon as the content differs so returning to an earlier
  // text cannot resurrect it; that also invalidates any pending click. Only the latest click
  // may resolve the pending state, so a slow earlier copy cannot overwrite a newer result.
  const [copyResult, setCopyResult] = useState<{
    text: string;
    status: "idle" | "copied" | "failed";
  } | null>(null);
  if (copyResult !== null && copyResult.text !== text) {
    setCopyResult(null);
  }
  const copyState = copyResult?.status ?? "idle";
  const preview = useMemo(() => boundPreviewText(text), [text]);
  const label = t(
    side === "before" ? "chat.diffPreviewBefore" : "chat.diffPreviewAfter",
  );
  const copyLabel = t(
    side === "before"
      ? "chat.diffPreviewCopyBefore"
      : "chat.diffPreviewCopyAfter",
  );

  return (
    <section aria-labelledby={labelId} className="px-3 py-2">
      <div className="mb-1 flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
        <span id={labelId}>{label}</span>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="h-6 px-2 text-[11px]"
          onClick={async () => {
            const pending = { text, status: "idle" } as const;
            setCopyResult(pending);
            let status: "copied" | "failed";
            try {
              await navigator.clipboard.writeText(text);
              status = "copied";
            } catch {
              status = "failed";
            }
            setCopyResult((current) =>
              current === pending ? { text, status } : current,
            );
          }}
        >
          {copyState === "copied"
            ? t("chat.diffPreviewCopied")
            : copyState === "failed"
              ? t("chat.diffPreviewCopyFailed")
              : copyLabel}
        </Button>
      </div>
      <pre
        data-selectable
        className={cn(
          "overflow-auto font-mono text-[11px] leading-5 whitespace-pre",
          maxHeightClassName,
        )}
      >
        {preview.text}
      </pre>
      {preview.truncated && (
        <p role="status" className="mt-1 text-[10.5px] text-muted-foreground">
          {t("chat.diffPreviewTruncated")}
        </p>
      )}
    </section>
  );
}

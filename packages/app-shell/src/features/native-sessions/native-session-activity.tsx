import { memo, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Button,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  cn,
} from "@ora/ui";
import {
  IconAlertTriangle,
  IconCheck,
  IconChevronDown,
  IconFileDiff,
  IconFileText,
  IconSearch,
  IconSparkles,
  IconTerminal2,
  IconTimeline,
  IconTool,
  IconWorld,
} from "@tabler/icons-react";
import { DiffView } from "../chat/diff-view";
import type {
  ActivityStep,
  NativeToolKind,
  PairedToolCall,
} from "./native-session-format";

/** Default cap on rendered lines and characters for tool output / raw input blocks. */
const MAX_TOOL_OUTPUT_LINES = 400;
const MAX_TOOL_OUTPUT_CHARS = 64_000;

interface BoundedTextResult {
  preview: string;
  truncated: boolean;
  shownLines: number;
  totalLines: number;
}

/** Bounds large tool outputs by line count and character count without freezing the DOM. */
function boundToolText(text: string): BoundedTextResult {
  if (text.length === 0) {
    return { preview: "", truncated: false, shownLines: 0, totalLines: 0 };
  }
  const lines = text.split(/\r?\n/);
  const totalLines = lines.length;
  if (
    totalLines <= MAX_TOOL_OUTPUT_LINES &&
    text.length <= MAX_TOOL_OUTPUT_CHARS
  ) {
    return {
      preview: text,
      truncated: false,
      shownLines: totalLines,
      totalLines,
    };
  }
  const kept: string[] = [];
  let chars = 0;
  for (const line of lines) {
    if (kept.length >= MAX_TOOL_OUTPUT_LINES) break;
    const nextChars = chars + line.length + (kept.length > 0 ? 1 : 0);
    if (nextChars > MAX_TOOL_OUTPUT_CHARS) {
      if (kept.length === 0) {
        kept.push(line.slice(0, MAX_TOOL_OUTPUT_CHARS));
      }
      break;
    }
    kept.push(line);
    chars = nextChars;
  }
  return {
    preview: kept.join("\n"),
    truncated: true,
    shownLines: kept.length,
    totalLines,
  };
}

/** Preformatted output block capped by default with an explicit notice and on-demand expand. */
function BoundedPre({ text, className }: { text: string; className: string }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const bounded = useMemo(() => boundToolText(text), [text]);
  const display = expanded || !bounded.truncated ? text : bounded.preview;

  return (
    <div className="flex flex-col">
      <pre data-selectable className={className}>
        {display}
      </pre>
      {bounded.truncated && (
        <div className="mt-1 flex items-center justify-between gap-2 text-[10.5px] text-muted-foreground">
          <span role="status">
            {t("nativeSessions.part.outputTruncated", {
              shown: bounded.shownLines,
              total: bounded.totalLines,
            })}
          </span>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-6 px-2 text-[11px]"
            onClick={() => setExpanded((current) => !current)}
          >
            {expanded
              ? t("nativeSessions.part.collapseOutput")
              : t("nativeSessions.part.showFullOutput")}
          </Button>
        </div>
      )}
    </div>
  );
}

/** Icon corresponding to a semantic tool kind, aligned with the main chat timeline. */
function ToolKindIcon({ kind }: { kind: NativeToolKind }) {
  const cls = "size-3.5 shrink-0 text-muted-foreground";
  switch (kind) {
    case "edit":
      return <IconFileDiff className={cls} />;
    case "shell":
      return <IconTerminal2 className={cls} />;
    case "read":
      return <IconFileText className={cls} />;
    case "search":
      return <IconSearch className={cls} />;
    case "web":
      return <IconWorld className={cls} />;
    default:
      return <IconTool className={cls} />;
  }
}

/** Expandable row for one paired tool call inside an activity timeline. */
function ToolStepRow({ tool }: { tool: PairedToolCall }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(tool.diff !== null);
  const rawInput = useMemo(() => {
    if (!open || tool.diff !== null || tool.shellCommand !== null) return "";
    try {
      return JSON.stringify(tool.input, null, 2);
    } catch {
      return String(tool.input);
    }
  }, [open, tool.diff, tool.shellCommand, tool.input]);

  return (
    <Collapsible
      open={open}
      onOpenChange={setOpen}
      className="rounded-md border border-border/70 bg-background/80"
    >
      <CollapsibleTrigger className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-muted/30">
        <ToolKindIcon kind={tool.kind} />
        <span className="shrink-0 font-mono text-[11.5px] font-medium text-foreground">
          {tool.name}
        </span>
        {tool.summary && (
          <span
            className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground"
            title={tool.summary}
          >
            {tool.summary}
          </span>
        )}
        {!tool.summary && <span className="min-w-0 flex-1" />}
        {tool.isError ? (
          <IconAlertTriangle className="size-3.5 shrink-0 text-amber-600/80 dark:text-amber-400/80" />
        ) : tool.resultText !== null ? (
          <IconCheck className="size-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
        ) : null}
        <IconChevronDown
          className={cn(
            "size-3.5 shrink-0 text-muted-foreground transition-transform",
            open && "rotate-180",
          )}
        />
      </CollapsibleTrigger>
      <CollapsibleContent className="flex flex-col gap-2 border-t border-border/60 px-2.5 py-2">
        {tool.diff ? (
          <DiffView
            path={tool.diff.path}
            oldText={tool.diff.oldText}
            newText={tool.diff.newText}
            maxHeightClassName="max-h-72"
          />
        ) : tool.shellCommand ? (
          <div className="overflow-hidden rounded-md border border-border bg-muted/40">
            <pre
              data-selectable
              className="overflow-x-auto px-2.5 py-1.5 font-mono text-[11px] leading-relaxed text-foreground"
            >
              $ {tool.shellCommand}
            </pre>
            {tool.resultText && (
              <BoundedPre
                text={tool.resultText}
                className="max-h-64 overflow-auto border-t border-border/70 px-2.5 py-1.5 font-mono text-[11px] whitespace-pre-wrap break-words leading-relaxed text-muted-foreground"
              />
            )}
          </div>
        ) : (
          <>
            <details className="group">
              <summary className="cursor-pointer select-none text-[11px] text-muted-foreground hover:text-foreground">
                {t("nativeSessions.part.input")}
              </summary>
              <BoundedPre
                text={rawInput}
                className="mt-1 max-h-56 overflow-auto rounded-md border border-border bg-muted/40 p-2 font-mono text-[11px] leading-relaxed"
              />
            </details>
            {tool.resultText !== null && tool.resultText.length > 0 && (
              <div>
                <div
                  className={cn(
                    "mb-1 text-[11px] font-medium",
                    tool.isError
                      ? "text-amber-700 dark:text-amber-400"
                      : "text-muted-foreground",
                  )}
                >
                  {tool.isError
                    ? t("nativeSessions.part.toolError")
                    : t("nativeSessions.part.toolResult")}
                </div>
                <BoundedPre
                  text={tool.resultText}
                  className="max-h-64 overflow-auto rounded-md border border-border bg-muted/30 p-2 font-mono text-[11px] whitespace-pre-wrap break-words leading-relaxed text-foreground/90"
                />
              </div>
            )}
          </>
        )}
        {tool.diff && tool.isError && tool.resultText && (
          <BoundedPre
            text={tool.resultText}
            className="max-h-40 overflow-auto rounded-md border border-amber-500/30 bg-amber-500/5 p-2 font-mono text-[11px] whitespace-pre-wrap text-foreground/90"
          />
        )}
      </CollapsibleContent>
    </Collapsible>
  );
}

/** Expandable reasoning block inside an activity timeline. */
function ThinkingStepRow({ text }: { text: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const preview = text.trim().split(/\r?\n/)[0]?.slice(0, 96) ?? "";

  return (
    <Collapsible
      open={open}
      onOpenChange={setOpen}
      className="rounded-md border border-border/60 bg-muted/20"
    >
      <CollapsibleTrigger className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-muted/40">
        <IconSparkles className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="shrink-0 text-[11.5px] font-medium text-muted-foreground">
          {t("nativeSessions.part.thinking")}
        </span>
        {!open && preview && (
          <span className="min-w-0 flex-1 truncate text-[11px] italic text-muted-foreground/80">
            {preview}
          </span>
        )}
        {(open || !preview) && <span className="min-w-0 flex-1" />}
        <IconChevronDown
          className={cn(
            "size-3.5 shrink-0 text-muted-foreground transition-transform",
            open && "rotate-180",
          )}
        />
      </CollapsibleTrigger>
      <CollapsibleContent className="border-t border-border/50 px-3 py-2">
        <p
          data-selectable
          className="whitespace-pre-wrap break-words text-[12px] italic leading-relaxed text-muted-foreground"
        >
          {text}
        </p>
      </CollapsibleContent>
    </Collapsible>
  );
}

/**
 * Collapsible timeline matching Ora's chat `ActivityGroup` language: summarizes consecutive
 * thinking blocks and paired tool invocations into one compact bar, expandable on demand.
 */
export const NativeActivityGroup = memo(function NativeActivityGroup({
  steps,
}: {
  steps: readonly ActivityStep[];
}) {
  const { t } = useTranslation();
  const hasError = steps.some((s) => s.kind === "tool" && s.tool.isError);
  const [open, setOpen] = useState(false);

  const summaryParts = useMemo(() => {
    let thinking = 0;
    const counts: Record<NativeToolKind, number> = {
      read: 0,
      edit: 0,
      shell: 0,
      search: 0,
      web: 0,
      other: 0,
    };
    for (const step of steps) {
      if (step.kind === "thinking") thinking += 1;
      else counts[step.tool.kind] += 1;
    }
    const labels: string[] = [];
    if (thinking > 0) labels.push(t("nativeSessions.activity.thinking"));
    for (const kind of [
      "read",
      "edit",
      "shell",
      "search",
      "web",
      "other",
    ] as const) {
      if (counts[kind] > 0) {
        labels.push(
          t(`nativeSessions.activity.${kind}`, { count: counts[kind] }),
        );
      }
    }
    return labels.join(" · ");
  }, [steps, t]);

  return (
    <Collapsible
      open={open}
      onOpenChange={setOpen}
      className="overflow-hidden rounded-r-md border-l-2 border-border bg-muted/15"
    >
      <CollapsibleTrigger className="flex min-h-9 w-full items-center gap-2 px-3 py-1.5 text-left transition-colors hover:bg-muted/30">
        <IconTimeline className="size-3.5 shrink-0 text-sky-700 dark:text-sky-400" />
        <span className="min-w-0 flex-1 truncate text-xs font-medium text-foreground/90">
          {summaryParts ||
            t("nativeSessions.activity.steps", { count: steps.length })}
        </span>
        <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground">
          {t("nativeSessions.activity.steps", { count: steps.length })}
        </span>
        {hasError ? (
          <IconAlertTriangle className="size-3.5 shrink-0 text-amber-600/80 dark:text-amber-400/80" />
        ) : (
          <IconCheck className="size-3.5 shrink-0 text-muted-foreground/70" />
        )}
        <IconChevronDown
          className={cn(
            "size-3.5 shrink-0 text-muted-foreground transition-transform",
            open && "rotate-180",
          )}
        />
      </CollapsibleTrigger>
      <CollapsibleContent className="flex flex-col gap-1.5 px-3 pt-1 pb-2.5">
        {steps.map((step, index) =>
          step.kind === "thinking" ? (
            <ThinkingStepRow key={index} text={step.text} />
          ) : (
            <ToolStepRow key={`${step.tool.id}-${index}`} tool={step.tool} />
          ),
        )}
      </CollapsibleContent>
    </Collapsible>
  );
});

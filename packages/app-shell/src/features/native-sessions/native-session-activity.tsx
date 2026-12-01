import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { diffLines } from "diff";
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
import type {
  ActivityStep,
  NativeToolDiff,
  NativeToolKind,
  PairedToolCall,
} from "./native-session-format";

interface DiffDisplayLine {
  kind: "context" | "added" | "removed" | "separator";
  oldLine: number | null;
  newLine: number | null;
  text: string;
}

const CONTEXT_LINES = 3;

/** Builds unified line diff rows using the workspace's maintained `diff` package. */
function buildDiffLines(oldText: string, newText: string): DiffDisplayLine[] {
  const result: DiffDisplayLine[] = [];
  let oldLine = 1;
  let newLine = 1;
  for (const part of diffLines(oldText, newText)) {
    const rawLines = part.value.split(/\r?\n/);
    if (rawLines.at(-1) === "") rawLines.pop();
    for (const text of rawLines) {
      if (part.added) {
        result.push({ kind: "added", oldLine: null, newLine: newLine++, text });
      } else if (part.removed) {
        result.push({
          kind: "removed",
          oldLine: oldLine++,
          newLine: null,
          text,
        });
      } else {
        result.push({
          kind: "context",
          oldLine: oldLine++,
          newLine: newLine++,
          text,
        });
      }
    }
  }
  return result;
}

/** Keeps changed hunks and surrounding context lines, inserting ellipsis separators between gaps. */
function selectChangedHunks(lines: DiffDisplayLine[]): DiffDisplayLine[] {
  const visible = new Set<number>();
  lines.forEach((line, index) => {
    if (line.kind === "context") return;
    const start = Math.max(0, index - CONTEXT_LINES);
    const end = Math.min(lines.length - 1, index + CONTEXT_LINES);
    for (let i = start; i <= end; i += 1) visible.add(i);
  });
  if (visible.size === 0 || visible.size === lines.length) return lines;
  const compact: DiffDisplayLine[] = [];
  let prev = -1;
  for (const idx of [...visible].sort((a, b) => a - b)) {
    if (prev !== -1 && idx > prev + 1) {
      compact.push({
        kind: "separator",
        oldLine: null,
        newLine: null,
        text: "…",
      });
    }
    compact.push(lines[idx]!);
    prev = idx;
  }
  return compact;
}

/** Colored inline unified diff view for edit/write tool calls. */
function ToolDiffView({ diff }: { diff: NativeToolDiff }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const lines = useMemo(
    () => buildDiffLines(diff.oldText, diff.newText),
    [diff.oldText, diff.newText],
  );
  const compact = useMemo(() => selectChangedHunks(lines), [lines]);
  const additions = lines.filter((l) => l.kind === "added").length;
  const deletions = lines.filter((l) => l.kind === "removed").length;
  const visible = expanded ? lines : compact;

  return (
    <div className="overflow-hidden rounded-md border border-border bg-background">
      <div className="flex items-center gap-2 border-b border-border bg-muted/40 px-2.5 py-1.5 text-[11px]">
        <span
          data-selectable
          className="min-w-0 flex-1 truncate font-mono"
          title={diff.path}
        >
          {diff.path}
        </span>
        <span className="font-mono text-emerald-600 dark:text-emerald-400">
          +{additions}
        </span>
        <span className="font-mono text-red-600 dark:text-red-400">
          -{deletions}
        </span>
      </div>
      <div className="max-h-72 overflow-auto font-mono text-[11px] leading-5">
        {visible.map((line, index) => (
          <div
            key={index}
            className={cn(
              "flex min-w-max",
              line.kind === "added" &&
                "bg-emerald-500/10 text-emerald-950 dark:text-emerald-100",
              line.kind === "removed" &&
                "bg-red-500/10 text-red-950 dark:text-red-100",
              line.kind === "separator" && "bg-muted/40 text-muted-foreground",
              line.kind === "context" && "text-muted-foreground",
            )}
          >
            <span className="w-9 shrink-0 select-none border-r border-border/50 px-1.5 text-right text-muted-foreground/60">
              {line.oldLine ?? ""}
            </span>
            <span className="w-9 shrink-0 select-none border-r border-border/50 px-1.5 text-right text-muted-foreground/60">
              {line.newLine ?? ""}
            </span>
            <span className="w-4 shrink-0 select-none text-center">
              {line.kind === "added"
                ? "+"
                : line.kind === "removed"
                  ? "-"
                  : " "}
            </span>
            <span data-selectable className="pr-3 whitespace-pre">
              {line.text}
            </span>
          </div>
        ))}
      </div>
      {compact.length < lines.length && (
        <div className="border-t border-border px-2 py-1">
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-6 text-[11px]"
            onClick={() => setExpanded((current) => !current)}
          >
            {expanded ? t("chat.diffCollapse") : t("chat.diffExpand")}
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
    try {
      return JSON.stringify(tool.input, null, 2);
    } catch {
      return String(tool.input);
    }
  }, [tool.input]);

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
          <ToolDiffView diff={tool.diff} />
        ) : tool.shellCommand ? (
          <div className="overflow-hidden rounded-md border border-border bg-muted/40">
            <pre
              data-selectable
              className="overflow-x-auto px-2.5 py-1.5 font-mono text-[11px] leading-relaxed text-foreground"
            >
              $ {tool.shellCommand}
            </pre>
            {tool.resultText && (
              <pre
                data-selectable
                className="max-h-64 overflow-auto border-t border-border/70 px-2.5 py-1.5 font-mono text-[11px] whitespace-pre-wrap break-words leading-relaxed text-muted-foreground"
              >
                {tool.resultText}
              </pre>
            )}
          </div>
        ) : (
          <>
            <details className="group">
              <summary className="cursor-pointer select-none text-[11px] text-muted-foreground hover:text-foreground">
                {t("nativeSessions.part.input")}
              </summary>
              <pre
                data-selectable
                className="mt-1 max-h-56 overflow-auto rounded-md border border-border bg-muted/40 p-2 font-mono text-[11px] leading-relaxed"
              >
                {rawInput}
              </pre>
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
                <pre
                  data-selectable
                  className="max-h-64 overflow-auto rounded-md border border-border bg-muted/30 p-2 font-mono text-[11px] whitespace-pre-wrap break-words leading-relaxed text-foreground/90"
                >
                  {tool.resultText}
                </pre>
              </div>
            )}
          </>
        )}
        {tool.diff && tool.isError && tool.resultText && (
          <pre
            data-selectable
            className="max-h-40 overflow-auto rounded-md border border-amber-500/30 bg-amber-500/5 p-2 font-mono text-[11px] whitespace-pre-wrap text-foreground/90"
          >
            {tool.resultText}
          </pre>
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
export function NativeActivityGroup({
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
}

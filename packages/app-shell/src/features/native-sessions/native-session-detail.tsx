import { useEffect, useMemo, useRef, useState, type ComponentPropsWithoutRef } from "react";
import { useTranslation } from "react-i18next";
import type { UrlTransform } from "react-markdown";
import type {
  NativeResumeShell,
  NativeSessionSummary,
  NativeTranscriptEntry,
} from "@ora/contracts";
import {
  Button,
  Dialog,
  DialogContent,
  DialogTitle,
  Popover,
  PopoverContent,
  PopoverTrigger,
  Spinner,
  cn,
} from "@ora/ui";
import {
  IconArrowDown,
  IconCheck,
  IconChevronDown,
  IconCode,
  IconCopy,
  IconGitBranch,
  IconHistory,
  IconLayoutSidebarLeftExpand,
  IconPhotoOff,
  IconTerminal2,
} from "@tabler/icons-react";
import { DragRegion } from "../../components/drag-region";
import { WindowControls } from "../../components/window-controls";
import { localizeContractError } from "../../i18n/contract-error";
import {
  useDefaultResumeShell,
  useNativeResumeCommand,
  useNativeTranscript,
} from "../../state/data/native-sessions";
import { useUiStore } from "../../state/stores/ui-store";
import { MarkdownDocument } from "../chat/markdown-message";
import { HarnessBadge } from "./harness-badge";
import { NativeActivityGroup } from "./native-session-activity";
import {
  compactTokens,
  normalizeTranscript,
  prettyCost,
  prettyDateTime,
  splitInjectedContext,
  totalTokens,
  type InjectedContextBlock,
  type NormalizedBlock,
} from "./native-session-format";

/** Flattens the infinite query's pages into one ordered entry list. */
function flattenEntries(
  pages: Array<{ entries: NativeTranscriptEntry[] }>,
): NativeTranscriptEntry[] {
  return pages.flatMap((page) => page.entries);
}

/** Small hover copy button matching Ora's main chat message actions. */
function CopyButton({ text, label }: { text: string; label: string }) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 1500);
    return () => clearTimeout(timer);
  }, [copied]);

  return (
    <Button
      type="button"
      variant="ghost"
      size="icon"
      className="size-6 text-muted-foreground opacity-0 transition-opacity group-hover/msg:opacity-100 focus-visible:opacity-100"
      aria-label={copied ? t("nativeSessions.detail.copied") : label}
      title={copied ? t("nativeSessions.detail.copied") : label}
      onClick={() => {
        navigator.clipboard?.writeText(text).then(
          () => setCopied(true),
          () => setCopied(false),
        );
      }}
    >
      {copied ? (
        <IconCheck className="size-3.5" />
      ) : (
        <IconCopy className="size-3.5" />
      )}
    </Button>
  );
}

/** Collapsible pill hiding agent-injected XML blocks (e.g. `<available_skills>`) above a prompt. */
function InjectedContextChip({
  blocks,
}: {
  blocks: readonly InjectedContextBlock[];
}) {
  const { t } = useTranslation();
  if (blocks.length === 0) return null;
  return (
    <details className="group w-full max-w-full rounded-lg border border-border/60 bg-muted/25 px-2.5 py-1 text-left">
      <summary className="flex cursor-pointer select-none items-center gap-1.5 text-[11px] text-muted-foreground hover:text-foreground">
        <IconCode className="size-3.5 shrink-0" />
        <span>
          {t("nativeSessions.detail.injectedContext", { count: blocks.length })}
        </span>
        <span className="truncate font-mono text-[10px] opacity-70">
          ({blocks.map((b) => `<${b.tag}>`).join(", ")})
        </span>
      </summary>
      <div className="mt-2 flex flex-col gap-2">
        {blocks.map((block, index) => (
          <pre
            key={index}
            data-selectable
            className="max-h-56 overflow-auto rounded-md border border-border/60 bg-background p-2 font-mono text-[11px] whitespace-pre-wrap break-words text-muted-foreground"
          >
            {block.content}
          </pre>
        ))}
      </div>
    </details>
  );
}

/** Inline image thumbnail that opens a full-resolution lightbox dialog on click. */
function ImageThumbnail({
  mimeType,
  data,
  onPreview,
}: {
  mimeType: string;
  data: string;
  onPreview: (src: string) => void;
}) {
  const { t } = useTranslation();
  const src = `data:${mimeType};base64,${data}`;
  return (
    <button
      type="button"
      onClick={() => onPreview(src)}
      aria-label={t("nativeSessions.detail.imagePreview")}
      className="group relative overflow-hidden rounded-lg border border-border bg-muted/30 transition-opacity hover:opacity-90"
    >
      <img
        src={src}
        alt={t("nativeSessions.detail.imagePreview")}
        className="max-h-48 max-w-xs object-contain"
      />
    </button>
  );
}

/**
 * Keeps embedded data: images and ordinary web/mail links intact for the image gate below;
 * every other scheme (javascript:, file:, ...) is stripped before reaching any component.
 */
const nativeTranscriptUrlTransform: UrlTransform = (url) =>
  /^(data:|https?:|mailto:)/i.test(url) ? url : "";

/**
 * Native transcripts are untrusted external history and the main WebView has no CSP:
 * only embedded data: images render; any other source shows a placeholder without
 * issuing a request (root ADR D4).
 */
function NativeTranscriptImage({ src, alt }: ComponentPropsWithoutRef<"img">) {
  const { t } = useTranslation();
  if (typeof src === "string" && src.startsWith("data:")) {
    return (
      <img
        src={src}
        alt={alt ?? ""}
        className="max-h-48 max-w-xs rounded-lg border border-border object-contain"
      />
    );
  }
  return (
    <span
      className="inline-flex items-center gap-1 rounded-md border border-border/60 bg-muted/30 px-2 py-0.5 text-[11px] text-muted-foreground"
      title={typeof src === "string" ? src : undefined}
    >
      <IconPhotoOff className="size-3.5" />
      {t("nativeSessions.detail.externalImageBlocked")}
    </span>
  );
}

/** Split resume button: primary click copies immediately, chevron opens preview & shell switch. */
function ResumeControl({ session }: { session: NativeSessionSummary }) {
  const { t } = useTranslation();
  const defaultShell = useDefaultResumeShell();
  const [shell, setShell] = useState<NativeResumeShell>(defaultShell);
  const commandQuery = useNativeResumeCommand(
    {
      harness: session.harness,
      nativeSessionId: session.nativeSessionId,
    },
    shell,
  );
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 1800);
    return () => clearTimeout(timer);
  }, [copied]);

  // react-query keeps the last successful `data` when a refetch fails, so a command the
  // backend now refuses (after a refresh, say) would otherwise stay copyable; a refused
  // command is no command.
  const command = commandQuery.isError ? null : (commandQuery.data?.command ?? null);
  const copyCommand = () => {
    if (!command) return;
    navigator.clipboard?.writeText(command).then(
      () => setCopied(true),
      () => setCopied(false),
    );
  };

  return (
    <div className="inline-flex shrink-0 items-center">
      <Button
        type="button"
        size="sm"
        variant="outline"
        disabled={command === null}
        onClick={copyCommand}
        className="h-8 gap-1.5 rounded-r-none border-r-0 px-2.5 text-xs"
      >
        {copied ? (
          <IconCheck className="size-3.5 text-emerald-600 dark:text-emerald-400" />
        ) : (
          <IconTerminal2 className="size-3.5" />
        )}
        <span>
          {copied
            ? t("nativeSessions.resumeCopied")
            : t("nativeSessions.resume")}
        </span>
      </Button>
      <Popover>
        <PopoverTrigger
          render={
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={command === null}
              aria-label={t("nativeSessions.resumePreview")}
              title={t("nativeSessions.resumePreview")}
              className="h-8 rounded-l-none px-1.5"
            />
          }
        >
          <IconChevronDown className="size-3.5" />
        </PopoverTrigger>
        <PopoverContent align="end" className="w-96 gap-2.5 p-3">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-medium">
              {t("nativeSessions.resumePreview")}
            </span>
            <div className="inline-flex rounded-md border border-border p-0.5 text-[11px]">
              {(["power_shell", "posix"] as const).map((option) => (
                <button
                  key={option}
                  type="button"
                  onClick={() => setShell(option)}
                  className={cn(
                    "rounded-sm px-2 py-0.5 transition-colors",
                    shell === option
                      ? "bg-secondary font-medium text-foreground"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  {t(`nativeSessions.resumeShell.${option}`)}
                </button>
              ))}
            </div>
          </div>
          <pre
            data-selectable
            className="overflow-x-auto rounded-md border border-border bg-muted/40 p-2 font-mono text-[11px] leading-relaxed"
          >
            {command ?? "…"}
          </pre>
          <div className="flex items-center justify-between gap-2">
            <span className="text-[11px] text-muted-foreground">
              {t("nativeSessions.resumeHint")}
            </span>
            <Button
              type="button"
              size="sm"
              variant="secondary"
              className="h-7 gap-1 px-2 text-xs"
              onClick={copyCommand}
            >
              {copied ? (
                <IconCheck className="size-3" />
              ) : (
                <IconCopy className="size-3" />
              )}
              {copied
                ? t("nativeSessions.detail.copied")
                : t("nativeSessions.resume")}
            </Button>
          </div>
        </PopoverContent>
      </Popover>
    </div>
  );
}

/** One normalized user or assistant turn aligned with Ora's primary chat visual style. */
function TurnView({
  block,
  onPreviewImage,
}: {
  block: NormalizedBlock;
  onPreviewImage: (src: string) => void;
}) {
  const { t } = useTranslation();

  if (block.kind === "user") {
    const { injected, body } = splitInjectedContext(block.text);
    const copyText = body || block.text;
    return (
      <div className="group/msg flex flex-col items-end gap-1.5 py-2.5">
        {injected.length > 0 && (
          <div className="w-full max-w-[85%]">
            <InjectedContextChip blocks={injected} />
          </div>
        )}
        {(body.length > 0 || block.images.length > 0) && (
          <div className="flex max-w-[85%] flex-col items-end gap-1.5">
            {block.images.length > 0 && (
              <div className="flex flex-wrap justify-end gap-2">
                {block.images.map((img, i) => (
                  <ImageThumbnail
                    key={i}
                    mimeType={img.mimeType}
                    data={img.data}
                    onPreview={onPreviewImage}
                  />
                ))}
              </div>
            )}
            {body.length > 0 && (
              <div className="relative max-w-full rounded-2xl rounded-br-md bg-secondary px-4 py-2.5 text-[13.5px] text-secondary-foreground">
                <MarkdownDocument
                  content={body}
                  density="compact"
                  components={{ img: NativeTranscriptImage }}
                  urlTransform={nativeTranscriptUrlTransform}
                />
              </div>
            )}
            {copyText && (
              <CopyButton
                text={copyText}
                label={t("nativeSessions.detail.copyMessage")}
              />
            )}
          </div>
        )}
      </div>
    );
  }

  const allAssistantText = block.segments
    .filter((seg): seg is { kind: "text"; text: string } => seg.kind === "text")
    .map((seg) => seg.text)
    .join("\n\n");

  return (
    <div className="group/msg flex flex-col gap-2.5 py-3">
      <div className="flex items-center gap-2 text-[11px] text-muted-foreground">
        <span className="font-medium text-foreground/80">
          {t("nativeSessions.role.assistant")}
        </span>
        {block.model && (
          <span className="font-mono text-[10.5px]">{block.model}</span>
        )}
        {block.subagentOf && (
          <span className="rounded border border-border px-1.5 py-px font-mono text-[10px]">
            {block.subagentOf}
          </span>
        )}
        <div className="flex-1" />
        {allAssistantText && (
          <CopyButton
            text={allAssistantText}
            label={t("nativeSessions.detail.copyMessage")}
          />
        )}
      </div>
      <div className="flex flex-col gap-3">
        {block.segments.map((segment, index) => {
          if (segment.kind === "activity") {
            return <NativeActivityGroup key={index} steps={segment.steps} />;
          }
          if (segment.kind === "image") {
            return (
              <div key={index} className="flex">
                <ImageThumbnail
                  mimeType={segment.mimeType}
                  data={segment.data}
                  onPreview={onPreviewImage}
                />
              </div>
            );
          }
          return (
            <div key={index} className="min-w-0 text-[13.5px] leading-relaxed">
              <MarkdownDocument
                content={segment.text}
                components={{ img: NativeTranscriptImage }}
                urlTransform={nativeTranscriptUrlTransform}
              />
            </div>
          );
        })}
      </div>
    </div>
  );
}

/** Full-width transcript reader for the session selected in the sidebar. */
export function NativeSessionDetail({
  session,
  harnessDisplayName,
}: {
  session: NativeSessionSummary | null;
  harnessDisplayName?: string;
}) {
  const { t, i18n } = useTranslation();
  const sidebarCollapsed = useUiStore((s) => s.sidebarCollapsed);
  const setSidebarCollapsed = useUiStore((s) => s.setSidebarCollapsed);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [previewSrc, setPreviewSrc] = useState<string | null>(null);
  const [copiedPath, setCopiedPath] = useState(false);

  useEffect(() => {
    if (!copiedPath) return;
    const timer = setTimeout(() => setCopiedPath(false), 1500);
    return () => clearTimeout(timer);
  }, [copiedPath]);

  const transcriptQuery = useNativeTranscript(
    session?.harness ?? null,
    session?.nativeSessionId ?? null,
  );
  const blocks = useMemo(
    () =>
      normalizeTranscript(flattenEntries(transcriptQuery.data?.pages ?? [])),
    [transcriptQuery.data],
  );

  // Group consecutive subagent blocks together for visual indentation.
  const grouped = useMemo(() => {
    const out: Array<{ subagentOf: string | null; items: NormalizedBlock[] }> =
      [];
    for (const block of blocks) {
      const last = out.at(-1);
      if (last && last.subagentOf === block.subagentOf) {
        last.items.push(block);
      } else {
        out.push({ subagentOf: block.subagentOf, items: [block] });
      }
    }
    return out;
  }, [blocks]);

  if (!session) {
    return (
      <div className="flex size-full min-w-0 flex-col bg-background text-foreground">
        <header className="flex h-14 shrink-0 items-center gap-2 px-3 sm:px-4">
          {sidebarCollapsed && (
            <Button
              type="button"
              variant="ghost"
              size="icon"
              onClick={() => setSidebarCollapsed(false)}
              aria-label={t("sidebar.expand")}
            >
              <IconLayoutSidebarLeftExpand />
            </Button>
          )}
          <DragRegion>
            <span className="text-[13px] text-muted-foreground">
              {t("nativeSessions.title")}
            </span>
          </DragRegion>
          <WindowControls />
        </header>
        <div className="flex flex-1 flex-col items-center justify-center gap-2 px-6 text-center">
          <IconHistory className="size-8 text-muted-foreground/40" />
          <p className="text-sm font-medium text-foreground/85">
            {t("nativeSessions.detail.emptyTitle")}
          </p>
          <p className="max-w-sm text-xs text-muted-foreground">
            {t("nativeSessions.detail.empty")}
          </p>
        </div>
      </div>
    );
  }

  const title =
    session.title?.trim() ||
    session.firstPrompt?.trim() ||
    t("nativeSessions.untitled");
  const usage = transcriptQuery.data?.pages[0]?.usage ?? session.usage;
  const transcriptTruncated =
    transcriptQuery.data?.pages.some((page) => page.truncated) ?? false;
  const tokens = totalTokens(usage);
  const cost = prettyCost(usage.costUsd);
  const when = prettyDateTime(
    session.updatedAt ?? session.createdAt,
    i18n.language,
  );

  return (
    <div className="relative flex size-full min-w-0 flex-col bg-background text-foreground">
      {/* Top 56px chrome aligns with the sidebar header and hosts native window controls. */}
      <header className="flex shrink-0 flex-col">
        <div className="flex h-14 shrink-0 items-center gap-2 px-3 sm:px-4">
          {sidebarCollapsed && (
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="size-8 shrink-0"
              onClick={() => setSidebarCollapsed(false)}
              aria-label={t("sidebar.expand")}
            >
              <IconLayoutSidebarLeftExpand />
            </Button>
          )}
          <DragRegion className="min-w-0 flex-1">
            <h2 className="truncate text-sm font-semibold tracking-[-0.01em]">
              {title}
            </h2>
          </DragRegion>
          {session.origin === "external" ? (
            <ResumeControl session={session} />
          ) : (
            <span className="inline-flex shrink-0 items-center gap-1 rounded-md border border-border/70 bg-muted/40 px-2 py-1 text-[11px] text-muted-foreground">
              <IconHistory className="size-3.5" />
              {session.origin === "ora"
                ? t("nativeSessions.oraManaged")
                : t("nativeSessions.ownershipUnknown")}
            </span>
          )}
          <WindowControls />
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-x-2 gap-y-1 border-y border-border/70 bg-muted/20 px-4 py-1.5 text-[11px] text-muted-foreground">
          <HarnessBadge
            harnessId={session.harness}
            displayName={harnessDisplayName}
          />
          {session.model && (
            <span className="font-mono text-[11px] text-foreground/75">
              {session.model}
            </span>
          )}
          {session.cwd && (
            <button
              type="button"
              title={t("nativeSessions.detail.copyPath")}
              onClick={() => {
                navigator.clipboard?.writeText(session.cwd).then(
                  () => setCopiedPath(true),
                  () => setCopiedPath(false),
                );
              }}
              className="max-w-[360px] truncate font-mono text-[11px] hover:text-foreground"
            >
              {copiedPath ? t("nativeSessions.detail.copied") : session.cwd}
            </button>
          )}
          {when && <span>· {when}</span>}
          {tokens > 0 && (
            <span
              className="font-mono"
              title={
                session.statsTruncated
                  ? t("nativeSessions.statsLowerBound")
                  : undefined
              }
            >
              ·{" "}
              {t("nativeSessions.tokens", {
                count: `${session.statsTruncated ? "≥" : ""}${compactTokens(tokens)}`,
              })}
            </span>
          )}
          {cost && (
            <span className="font-mono">
              · {t("nativeSessions.cost", { cost })}
            </span>
          )}
          {session.branchCount > 1 && (
            <span
              className="inline-flex items-center gap-0.5 rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-foreground/80"
              title={t("nativeSessions.detail.branchNotice", {
                count: session.branchCount,
              })}
            >
              <IconGitBranch className="size-3" />
              {session.statsTruncated ? "≥" : ""}
              {t("nativeSessions.branches", { count: session.branchCount })}
            </span>
          )}
        </div>
        {/* Why there is no resume control is stated in visible text, not only in a tooltip. */}
        {session.origin !== "external" && (
          <p
            role="status"
            className="shrink-0 border-b border-border/70 bg-muted/20 px-4 py-1.5 text-[11px] leading-snug text-muted-foreground"
          >
            {session.origin === "ora"
              ? t("nativeSessions.oraManagedHint")
              : t("nativeSessions.ownershipUnknownHint")}
          </p>
        )}
      </header>

      <div ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
        <div className="mx-auto flex w-full max-w-3xl flex-col">
          {transcriptTruncated && (
            <p
              data-selectable
              role="status"
              className="mb-3 rounded-md border border-border/60 bg-muted/30 px-3 py-2 text-[11px] leading-snug text-muted-foreground"
            >
              {t("nativeSessions.detail.transcriptTruncated")}
            </p>
          )}
          {transcriptQuery.isPending && (
            <div className="flex items-center justify-center gap-2 py-10 text-xs text-muted-foreground">
              <Spinner className="size-3.5" />
              {t("nativeSessions.detail.loading")}
            </div>
          )}
          {transcriptQuery.error && (
            <p data-selectable className="py-3 text-xs text-destructive">
              {t("nativeSessions.transcriptFailed", {
                reason: localizeContractError(transcriptQuery.error, t),
              })}
            </p>
          )}
          {grouped.map((group, groupIndex) =>
            group.subagentOf === null ? (
              group.items.map((block, idx) => (
                <TurnView
                  key={`${groupIndex}:${idx}`}
                  block={block}
                  onPreviewImage={setPreviewSrc}
                />
              ))
            ) : (
              <div
                key={groupIndex}
                className="my-2 ml-3 flex flex-col border-l-2 border-border pl-4"
              >
                {group.items.map((block, idx) => (
                  <TurnView
                    key={idx}
                    block={block}
                    onPreviewImage={setPreviewSrc}
                  />
                ))}
              </div>
            ),
          )}
          {transcriptQuery.hasNextPage && (
            <div className="flex justify-center py-4">
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={transcriptQuery.isFetchingNextPage}
                onClick={() => transcriptQuery.fetchNextPage()}
              >
                {t("nativeSessions.detail.loadMore")}
              </Button>
            </div>
          )}
        </div>
      </div>

      {blocks.length > 6 && (
        <Button
          type="button"
          size="icon"
          variant="secondary"
          aria-label={t("nativeSessions.detail.scrollBottom")}
          title={t("nativeSessions.detail.scrollBottom")}
          onClick={() =>
            scrollRef.current?.scrollTo({
              top: scrollRef.current.scrollHeight,
              behavior: "smooth",
            })
          }
          className="absolute right-6 bottom-5 size-8 rounded-full shadow-md"
        >
          <IconArrowDown className="size-4" />
        </Button>
      )}

      <Dialog
        open={previewSrc !== null}
        onOpenChange={(open) => {
          if (!open) setPreviewSrc(null);
        }}
      >
        <DialogContent className="max-w-4xl p-3">
          <DialogTitle className="text-xs font-medium text-muted-foreground">
            {t("nativeSessions.detail.imagePreview")}
          </DialogTitle>
          {previewSrc && (
            <img
              src={previewSrc}
              alt={t("nativeSessions.detail.imagePreview")}
              className="max-h-[75vh] w-full rounded object-contain"
            />
          )}
        </DialogContent>
      </Dialog>
    </div>
  );
}

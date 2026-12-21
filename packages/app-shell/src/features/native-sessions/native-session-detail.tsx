import {
  memo,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ComponentPropsWithoutRef,
} from "react";
import { useTranslation } from "react-i18next";
import { useQueryClient } from "@tanstack/react-query";
import type { TFunction } from "i18next";
import type { ExtraProps } from "react-markdown";
import {
  RemoteContractError,
  type NativeResumeShell,
  type NativeSessionSummary,
  type NativeTranscriptEntry,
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
  resetNativeTranscript,
  useDefaultResumeShell,
  useNativeResumeCommand,
  useNativeTranscript,
} from "../../state/data/native-sessions";
import { useUiStore } from "../../state/stores/ui-store";
import { MarkdownDocument } from "../chat/markdown-message";
import { HarnessBadge } from "./harness-badge";
import { NativeActivityGroup } from "./native-session-activity";
import {
  areNormalizedBlocksEqual,
  blockedTranscriptImageUrl,
  compactTokens,
  nativeSessionKey,
  nativeTranscriptUrlTransform,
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
  pages: ReadonlyArray<{ entries: NativeTranscriptEntry[] }>,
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

/** Working-directory copy button isolated so its copied state never re-renders transcript turns. */
function CopyPathButton({ cwd }: { cwd: string }) {
  const { t } = useTranslation();
  const [copiedPath, setCopiedPath] = useState(false);

  useEffect(() => {
    if (!copiedPath) return;
    const timer = setTimeout(() => setCopiedPath(false), 1500);
    return () => clearTimeout(timer);
  }, [copiedPath]);

  return (
    <button
      type="button"
      title={t("nativeSessions.detail.copyPath")}
      onClick={() => {
        navigator.clipboard?.writeText(cwd).then(
          () => setCopiedPath(true),
          () => setCopiedPath(false),
        );
      }}
      className="max-w-[360px] truncate font-mono text-[11px] hover:text-foreground"
    >
      {copiedPath ? t("nativeSessions.detail.copied") : cwd}
    </button>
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
 * Native transcripts are untrusted external history and the main WebView has no CSP:
 * only embedded data:image/* images render; any other source shows a placeholder without
 * issuing a request (root ADR D4).
 */
function NativeTranscriptImage({
  src,
  alt,
  node,
}: ComponentPropsWithoutRef<"img"> & ExtraProps) {
  const { t } = useTranslation();
  if (typeof src === "string" && /^data:image\//i.test(src)) {
    return (
      <img
        src={src}
        alt={alt ?? ""}
        className="max-h-48 max-w-xs rounded-lg border border-border object-contain"
      />
    );
  }
  const blockedSrc = blockedTranscriptImageUrl(node);
  return (
    <span
      className="inline-flex items-center gap-1 rounded-md border border-border/60 bg-muted/30 px-2 py-0.5 text-[11px] text-muted-foreground"
      title={blockedSrc}
    >
      <IconPhotoOff className="size-3.5" />
      {t("nativeSessions.detail.externalImageBlocked")}
    </span>
  );
}

/** Stable markdown override object so memoized turns never receive a fresh components map. */
const TRANSCRIPT_MARKDOWN_COMPONENTS = { img: NativeTranscriptImage };

/** Maps a backend resume-command rejection onto a user-readable reason. */
function formatResumeRejection(error: unknown, t: TFunction): string {
  if (error instanceof RemoteContractError) {
    if (error.code === "invalid_request") {
      return t("nativeSessions.resumeRejectedInvalid");
    }
    if (error.code === "native_session_not_found") {
      return t("nativeSessions.resumeRejectedNotFound");
    }
  }
  return t("nativeSessions.resumeRejectedFallback", {
    reason: localizeContractError(error, t),
  });
}

/**
 * Header chrome for a selected native session, owning on-demand resume command state and
 * copy-path feedback so interactions here never re-render the transcript body.
 */
function DetailHeader({
  session,
  harnessDisplayName,
}: {
  session: NativeSessionSummary;
  harnessDisplayName?: string;
}) {
  const { t, i18n } = useTranslation();
  const sidebarCollapsed = useUiStore((s) => s.sidebarCollapsed);
  const setSidebarCollapsed = useUiStore((s) => s.setSidebarCollapsed);
  const defaultShell = useDefaultResumeShell();
  const [shell, setShell] = useState<NativeResumeShell>(defaultShell);
  const [previewOpen, setPreviewOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 1800);
    return () => clearTimeout(timer);
  }, [copied]);

  const isExternal = session.origin === "external";
  const commandQuery = useNativeResumeCommand(
    isExternal
      ? {
          harness: session.harness,
          nativeSessionId: session.nativeSessionId,
        }
      : null,
    shell,
    { enabled: isExternal && previewOpen },
  );

  // Close the preview popover immediately if the backend rejects the command.
  if (commandQuery.isError && previewOpen) {
    setPreviewOpen(false);
  }

  // Never treat stale cached data as valid while a fetch is in flight or after an error.
  const command =
    commandQuery.isError || commandQuery.isFetching
      ? null
      : (commandQuery.data?.command ?? null);
  const resumeDisabled = commandQuery.isFetching || commandQuery.isError;

  const copyCommandText = async (text: string) => {
    try {
      await navigator.clipboard?.writeText(text);
      if (mountedRef.current) setCopied(true);
    } catch {
      if (mountedRef.current) setCopied(false);
    }
  };

  const handleCopyClick = async () => {
    if (resumeDisabled) return;
    if (command !== null) {
      await copyCommandText(command);
      return;
    }
    const result = await commandQuery.refetch();
    if (!mountedRef.current) return;
    if (result.isError || !result.data?.command) return;
    await copyCommandText(result.data.command);
  };

  const title =
    session.title?.trim() ||
    session.firstPrompt?.trim() ||
    t("nativeSessions.untitled");

  // Header stats come exclusively from the session summary so `session.statsTruncated`
  // (`≥`) always matches the exact numbers it annotates across all harnesses.
  const tokens = totalTokens(session.usage);
  const cost = prettyCost(session.usage.costUsd);
  const when = prettyDateTime(
    session.updatedAt ?? session.createdAt,
    i18n.language,
  );
  const lowerBoundPrefix = session.statsTruncated ? "≥" : "";
  const lowerBoundTitle = session.statsTruncated
    ? t("nativeSessions.statsLowerBound")
    : undefined;

  return (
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
        {isExternal ? (
          <div className="inline-flex shrink-0 items-center">
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={resumeDisabled}
              onClick={() => void handleCopyClick()}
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
            <Popover
              open={previewOpen && !commandQuery.isError}
              onOpenChange={(next) => {
                if (commandQuery.isError) return;
                setPreviewOpen(next);
              }}
            >
              <PopoverTrigger
                render={
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={resumeDisabled}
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
                    disabled={command === null}
                    className="h-7 gap-1 px-2 text-xs"
                    onClick={() => void handleCopyClick()}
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
        {session.cwd && <CopyPathButton cwd={session.cwd} />}
        {when && <span>· {when}</span>}
        {tokens > 0 && (
          <span className="font-mono" title={lowerBoundTitle}>
            ·{" "}
            {t("nativeSessions.tokens", {
              count: `${lowerBoundPrefix}${compactTokens(tokens)}`,
            })}
          </span>
        )}
        {cost && (
          <span className="font-mono" title={lowerBoundTitle}>
            · {lowerBoundPrefix}
            {t("nativeSessions.cost", { cost })}
          </span>
        )}
        {session.branchCount > 1 && (
          <span
            className="inline-flex items-center gap-0.5 rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-foreground/80"
            title={
              session.statsTruncated
                ? t("nativeSessions.statsLowerBound")
                : t("nativeSessions.detail.branchNotice", {
                    count: session.branchCount,
                  })
            }
          >
            <IconGitBranch className="size-3" />
            {lowerBoundPrefix}
            {t("nativeSessions.branches", { count: session.branchCount })}
          </span>
        )}
      </div>
      {/* Why there is no resume control is stated in visible text, not only in a tooltip. */}
      {!isExternal && (
        <p
          role="status"
          className="shrink-0 border-b border-border/70 bg-muted/20 px-4 py-1.5 text-[11px] leading-snug text-muted-foreground"
        >
          {session.origin === "ora"
            ? t("nativeSessions.oraManagedHint")
            : t("nativeSessions.ownershipUnknownHint")}
        </p>
      )}
      {isExternal && commandQuery.isError && (
        <p
          role="status"
          data-selectable
          className="shrink-0 border-b border-amber-500/30 bg-amber-500/10 px-4 py-1.5 text-[11px] leading-snug text-amber-800 dark:text-amber-200"
        >
          {formatResumeRejection(commandQuery.error, t)}
        </p>
      )}
    </header>
  );
}

interface TurnViewProps {
  block: NormalizedBlock;
  onPreviewImage: (src: string) => void;
}

/** Skips re-rendering unchanged turns when header state toggles or subsequent pages append. */
function areTurnViewPropsEqual(
  prev: TurnViewProps,
  next: TurnViewProps,
): boolean {
  return (
    prev.onPreviewImage === next.onPreviewImage &&
    areNormalizedBlocksEqual(prev.block, next.block)
  );
}

/** One normalized user or assistant turn aligned with Ora's primary chat visual style. */
const TurnView = memo(function TurnView({
  block,
  onPreviewImage,
}: TurnViewProps) {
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
                  components={TRANSCRIPT_MARKDOWN_COMPONENTS}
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
        {block.subagentLabel && (
          <span
            title={
              block.subagentOf && block.subagentOf !== block.subagentLabel
                ? `${block.subagentLabel}\n${block.subagentOf}`
                : block.subagentLabel
            }
            className="min-w-0 truncate rounded border border-border px-1.5 py-px font-mono text-[10px]"
          >
            {block.subagentLabel}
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
                components={TRANSCRIPT_MARKDOWN_COMPONENTS}
                urlTransform={nativeTranscriptUrlTransform}
              />
            </div>
          );
        })}
      </div>
    </div>
  );
}, areTurnViewPropsEqual);

/** Full-width transcript reader for the session selected in the sidebar. */
export function NativeSessionDetail({
  session,
  harnessDisplayName,
}: {
  session: NativeSessionSummary | null;
  harnessDisplayName?: string;
}) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const sidebarCollapsed = useUiStore((s) => s.sidebarCollapsed);
  const setSidebarCollapsed = useUiStore((s) => s.setSidebarCollapsed);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [previewSrc, setPreviewSrc] = useState<string | null>(null);
  const [driftedSessionKey, setDriftedSessionKey] = useState<string | null>(
    null,
  );

  const sessionKey = session ? nativeSessionKey(session) : null;
  // A drift notice belongs to the session that drifted. Drop a marker left by another session
  // while rendering the new one, so reopening the drifted session later does not replay a
  // stale notice without an effect-driven cascading render.
  if (driftedSessionKey !== null && driftedSessionKey !== sessionKey) {
    setDriftedSessionKey(null);
  }
  const transcriptQuery = useNativeTranscript(
    session?.harness ?? null,
    session?.nativeSessionId ?? null,
  );

  const rawPages = useMemo(
    () => transcriptQuery.data?.pages ?? [],
    [transcriptQuery.data],
  );
  const baseGeneration = rawPages[0]?.generation;
  const hasGenerationDrift =
    rawPages.length > 1 &&
    baseGeneration !== undefined &&
    rawPages.some((page) => page.generation !== baseGeneration);

  if (
    hasGenerationDrift &&
    sessionKey !== null &&
    driftedSessionKey !== sessionKey
  ) {
    setDriftedSessionKey(sessionKey);
  }

  useEffect(() => {
    if (!hasGenerationDrift || !session) return;
    resetNativeTranscript(
      queryClient,
      session.harness,
      session.nativeSessionId,
    );
  }, [hasGenerationDrift, queryClient, session]);

  const stablePages = useMemo(
    () => (hasGenerationDrift ? rawPages.slice(0, 1) : rawPages),
    [hasGenerationDrift, rawPages],
  );

  const blocks = useMemo(
    () => normalizeTranscript(flattenEntries(stablePages)),
    [stablePages],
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

  const transcriptTruncated = stablePages.some((page) => page.truncated);
  const showGenerationDriftNotice =
    sessionKey !== null && driftedSessionKey === sessionKey;

  return (
    <div className="relative flex size-full min-w-0 flex-col bg-background text-foreground">
      {/* Top 56px chrome aligns with the sidebar header and hosts native window controls. */}
      <DetailHeader
        key={sessionKey}
        session={session}
        harnessDisplayName={harnessDisplayName}
      />

      <div ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
        <div className="mx-auto flex w-full max-w-3xl flex-col">
          {showGenerationDriftNotice && (
            <p
              data-selectable
              role="status"
              className="mb-3 rounded-md border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-[11px] leading-snug text-amber-800 dark:text-amber-200"
            >
              {t("nativeSessions.detail.generationDrifted")}
            </p>
          )}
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
          {transcriptQuery.hasNextPage && !hasGenerationDrift && (
            <div className="flex justify-center py-4">
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={transcriptQuery.isFetchingNextPage}
                onClick={() => {
                  if (driftedSessionKey === sessionKey) {
                    setDriftedSessionKey(null);
                  }
                  void transcriptQuery.fetchNextPage();
                }}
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

import { useEffect, useState, type ReactNode } from "react";
import { IconFileDiff } from "@tabler/icons-react";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
  toast,
} from "@ora/ui";
import { useOptionalPlatform, usePlatform } from "../../../platform";
import { useTranslation } from "react-i18next";
import {
  isAbsoluteWorkspacePath,
  joinOsAbsolutePath,
} from "../../../lib/workspace-path";
import { parseChatHref } from "./parse";
import { ChatExternalLink } from "../chat-external-link";
import {
  fileNavigationLocation,
  useTaskChangesNavigation,
} from "../../diff/task-changes-navigation-context";
import { classifyChatCandidate, type ChatLinkClassification } from "./classify";
import { writeClipboardText } from "../../editor/text-edit-context-menu";
import { useDocumentActions } from "./use-document-actions";
import { useChatLinkContext } from "./context";

const INLINE_CODE_CLASS =
  "rounded-sm border border-border/70 bg-muted/80 px-1.5 py-[0.15em] font-mono text-[0.85em]";

/** Codex-style file citation: blue path text and a dashed underline on hover. */
const CHAT_FILE_LINK_CLASS =
  "inline cursor-pointer border-0 bg-transparent p-0 font-mono text-[0.85em] font-normal text-sky-700 no-underline decoration-sky-700 decoration-dashed underline-offset-[3px] select-text hover:underline focus-visible:rounded-sm focus-visible:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring dark:text-sky-400 dark:decoration-sky-400";

const CHAT_FILE_LINK_CODE_CLASS =
  "border-0 bg-transparent p-0 font-[inherit] text-[length:inherit] text-inherit leading-[inherit]";

const CHAT_DIFF_BADGE_CLASS =
  "inline-flex shrink-0 translate-y-[0.08em] items-center gap-0.5 pr-1 font-mono text-[0.8em] font-medium text-violet-700 dark:text-violet-400";

export interface ChatFileLinkProps {
  source: "inline-code" | "href";
  raw: string;
  children: ReactNode;
  className?: string;
  /** When classification misses, inline code stays a chip unless this is `text`. */
  unmatched?: "code" | "text";
}

type FileLinkClassification = Extract<
  ChatLinkClassification,
  { kind: "diff" | "files" | "directory" | "artifact" | "document" }
>;

/** Opens the classified in-app target for a chat file mention. */
function openClassified(
  classified: FileLinkClassification,
  navigation: NonNullable<ReturnType<typeof useTaskChangesNavigation>>,
) {
  if (classified.kind === "artifact") {
    navigation.openWorkspaceArtifact?.(
      classified.path,
      classified.line,
      classified.column,
    );
    return;
  }
  if (classified.kind === "directory") {
    if (
      classified.path !== "" &&
      navigation.openWorkspaceArtifact !== undefined
    ) {
      navigation.openWorkspaceArtifact(classified.path);
    } else {
      navigation.openWorkspaceDirectory?.(classified.path);
    }
    return;
  }
  if (classified.kind === "diff") {
    navigation.openDiff(
      classified.path,
      fileNavigationLocation({
        line: classified.line,
        endLine: classified.endLine,
      }),
    );
    return;
  }
  navigation.openWorkspaceFile(
    classified.path,
    fileNavigationLocation({
      line: classified.line,
      endLine: classified.endLine,
      column: classified.column,
    }),
  );
}

/**
 * Focusable chat artifact control: left click routes by role, right click offers
 * OS handoff. Diff links also offer Preview in Files; Files links have no extra
 * in-app item because left click already opens Files.
 *
 * Platform is read only after a candidate classifies as a file link so tests
 * that render tool locations without a PlatformProvider keep working.
 */
export function ChatFileLink({
  source,
  raw,
  children,
  className,
  unmatched = "code",
}: ChatFileLinkProps) {
  const chatLink = useChatLinkContext();
  const navigation = useTaskChangesNavigation();
  const host = useOptionalPlatform();
  const classified = classifyChatCandidate({
    canOpenDocument: !!host?.locationActions.openDocument,
    source,
    raw,
    index: chatLink?.index ?? { edited: [], referenced: [] },
    hasNavigation: navigation !== null && chatLink !== null,
    cwd: chatLink?.cwd,
    onServer: chatLink?.onServer,
  });

  if (classified.kind === "web") {
    return (
      <ChatExternalLink
        className={
          className ??
          "font-medium text-primary underline decoration-primary/45 underline-offset-4 transition-colors hover:decoration-primary focus-visible:rounded-sm focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
        }
        href={classified.href}
      >
        {children}
      </ChatExternalLink>
    );
  }

  const filesBlocked =
    navigation?.filesScope === "pending" ||
    navigation?.filesScope === "unavailable";
  const needsFiles =
    classified.kind === "files" ||
    classified.kind === "directory" ||
    classified.kind === "artifact";
  // Only an explicitly absolute citation can be revealed without a Files scope.
  // An index hit may have a different spelling, including a relative one.
  const parsed = filesBlocked && needsFiles ? parseChatHref(raw) : null;
  // On a server the same spelling names another file, so nothing here may reveal it.
  const revealPath =
    parsed?.kind === "file" &&
    chatLink?.onServer !== true &&
    isAbsoluteWorkspacePath(parsed.path) &&
    host?.locationActions.openDocument &&
    host.locationActions.canRevealInFileManager !== false
      ? parsed.path.replace(/^\/(?=[a-z]:[\\/])/i, "").replaceAll("\\", "/")
      : null;
  if (
    classified.kind === "none" ||
    (filesBlocked && needsFiles && !revealPath) ||
    chatLink === null ||
    navigation === null
  ) {
    if (source === "inline-code" && unmatched === "code") {
      return <code className={className ?? INLINE_CODE_CLASS}>{children}</code>;
    }
    return <>{children}</>;
  }

  return (
    <LinkedChatFile
      source={source}
      raw={raw}
      className={className}
      initial={classified}
      filesBlocked={filesBlocked}
      revealPath={revealPath}
    >
      {children}
    </LinkedChatFile>
  );
}

/** Desktop cwd resolution and context menu live here so plain-code fallbacks stay platform-free. */
function LinkedChatFile({
  source,
  raw,
  className,
  initial,
  filesBlocked,
  revealPath,
  children,
}: {
  source: "inline-code" | "href";
  raw: string;
  className?: string;
  initial: FileLinkClassification;
  filesBlocked: boolean;
  revealPath: string | null;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const chatLink = useChatLinkContext()!;
  const navigation = useTaskChangesNavigation()!;
  const { locationActions } = usePlatform();
  const [desktopCwd, setDesktopCwd] = useState<string | null>(null);

  useEffect(() => {
    // Desktop is the only host: locationActions is always the cwd + OS-open
    // pair, not a supported/unsupported discriminant. Main-Workspace drafts rely
    // on MessageList's Workspace cwd instead of resolveTaskCwd.
    const taskId = chatLink.taskId;
    // The message list resolves the checkout once per turn; only fall back to
    // the per-link IPC when it has no cwd to hand down.
    if (taskId === undefined || chatLink.cwd !== undefined) return;
    let cancelled = false;
    void locationActions
      .resolveTaskCwd(taskId)
      .then((path) => {
        if (cancelled) return;
        // Empty cwd is the same as "not resolved yet": keep null so tests and
        // first paint do not get a redundant setState after the stub resolves.
        const next = path.trim() === "" ? null : path;
        setDesktopCwd((current) => (current === next ? current : next));
      })
      .catch(() => {
        if (!cancelled) {
          setDesktopCwd((current) => (current === null ? current : null));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [chatLink.taskId, chatLink.cwd, locationActions]);

  const cwd = desktopCwd ?? chatLink.cwd ?? null;
  const onServer = chatLink.onServer ?? false;
  const refreshed = classifyChatCandidate({
    source,
    raw,
    index: chatLink.index,
    hasNavigation: true,
    canOpenDocument: !!locationActions.openDocument,
    cwd,
    onServer,
  });
  // A late-resolved cwd can turn an unopenable absolute hit into a real target;
  // directory and artifact hits refresh the same way as file hits.
  const classified: FileLinkClassification =
    refreshed.kind === "none" || refreshed.kind === "web" ? initial : refreshed;

  // Explorer / VS Code / copy need a host path. Hide them until cwd is known
  // rather than handing a worktree-relative path to the OS.
  const osPath =
    revealPath || cwd === null
      ? null
      : joinOsAbsolutePath(classified.displayPath, cwd);
  // These read and open files of this computer, where a path of a server names another file.
  const actions = useDocumentActions(onServer ? null : osPath);
  const ariaLabel = t(
    classified.kind === "directory" || classified.kind === "artifact"
      ? "chat.fileLink.pathAria"
      : "chat.fileLink.aria",
    { path: classified.path },
  );
  const linkClassName = [CHAT_FILE_LINK_CLASS, className]
    .filter((part) => part !== undefined && part !== "")
    .join(" ");
  const showsDiff = classified.kind === "diff" && !onServer;
  const showPreviewInFiles = showsDiff && !filesBlocked;
  const diffBadge = showsDiff ? (
    <span
      className={CHAT_DIFF_BADGE_CLASS}
      aria-hidden="true"
      data-diff-reference="true"
    >
      <IconFileDiff className="size-3" stroke={2.25} />
    </span>
  ) : null;
  const triggerChildren =
    source === "inline-code" ? (
      <code className={CHAT_FILE_LINK_CODE_CLASS}>{children}</code>
    ) : (
      children
    );
  const buttonProps = {
    type: "button" as const,
    className: linkClassName,
    title: revealPath ?? classified.displayPath,
    "aria-label": revealPath
      ? `${t("locationActions.explorer")} ${revealPath}`
      : ariaLabel,
    onClick: () => {
      if (revealPath) {
        void reveal();
        return;
      }
      if (classified.kind === "document") {
        void actions.launch("document");
        return;
      }
      openClassified(classified, navigation);
    },
  };

  const reveal = async () => {
    const target = revealPath ?? osPath;
    if (!target || onServer || !locationActions.openDocument) return;
    try {
      await locationActions.openDocument(target, "explorer");
    } catch {
      toast.error(t("locationActions.documentFailed"));
    }
  };

  const copyPath = async () => {
    if (osPath === null) return;
    const ok = await writeClipboardText(osPath);
    if (ok) {
      toast.success(t("locationActions.copied"));
    } else {
      toast.error(t("locationActions.copyFailed"));
    }
  };

  const hasContextMenu =
    revealPath !== null || osPath !== null || showPreviewInFiles;

  return (
    <ContextMenu
      onOpenChange={(open) => {
        if (open && !revealPath) void actions.probe();
      }}
    >
      <ContextMenuTrigger
        // Override the shared trigger's select-none so path text stays in the
        // transcript selection / clipboard (global button rules also opt out).
        className="select-text"
        render={<button {...buttonProps} />}
      >
        {diffBadge}
        {triggerChildren}
      </ContextMenuTrigger>
      {actions.changed && (
        <span
          role="status"
          className="ml-1 text-xs text-amber-700 dark:text-amber-300"
        >
          {t("locationActions.changed")}
        </span>
      )}
      {hasContextMenu && (
        <ContextMenuContent>
          {revealPath && (
            <ContextMenuItem onClick={() => void reveal()}>
              {t("locationActions.explorer")}
            </ContextMenuItem>
          )}
          {osPath !== null && (
            <>
              {!onServer && (
                <>
                  {classified.kind !== "document" &&
                    classified.kind !== "diff" && (
                    <ContextMenuItem
                      onClick={() => openClassified(classified, navigation)}
                    >
                      {t("locationActions.openFile")}
                    </ContextMenuItem>
                  )}
                  {locationActions.openDocument && (
                    <ContextMenuItem
                      onClick={() => void actions.launch("document")}
                    >
                      {t("locationActions.defaultApp")}
                    </ContextMenuItem>
                  )}
                  {locationActions.openDocument &&
                    locationActions.canRevealInFileManager !== false && (
                      <ContextMenuItem onClick={() => void reveal()}>
                        {t("locationActions.explorer")}
                      </ContextMenuItem>
                    )}
                  {locationActions.openDocument &&
                    locationActions.canRevealInFileManager !== false &&
                    classified.kind !== "document" && (
                      <ContextMenuItem
                        onClick={() => void actions.launch("vscode")}
                      >
                        {t("locationActions.vscode")}
                      </ContextMenuItem>
                    )}
                </>
              )}
              <ContextMenuItem onClick={() => void copyPath()}>
                {t("locationActions.copyPath")}
              </ContextMenuItem>
            </>
          )}
          {osPath !== null && showPreviewInFiles && <ContextMenuSeparator />}
          {showPreviewInFiles && (
            <ContextMenuItem
              onClick={() =>
                navigation.openWorkspaceFile(
                  classified.path,
                  fileNavigationLocation({
                    line: classified.line,
                    endLine: classified.endLine,
                    column: classified.column,
                  }),
                )
              }
            >
              {t("chat.fileLink.previewInFiles")}
            </ContextMenuItem>
          )}
          {osPath !== null && (
            <>
              {actions.isFile && (
                <ContextMenuItem onClick={() => void actions.perform("saveAs")}>
                  {t("locationActions.saveAs")}
                </ContextMenuItem>
              )}
              {actions.isFile && (
                <ContextMenuItem
                  onClick={() => void actions.perform("copyText")}
                >
                  {t("locationActions.copyText")}
                </ContextMenuItem>
              )}
            </>
          )}
        </ContextMenuContent>
      )}
    </ContextMenu>
  );
}

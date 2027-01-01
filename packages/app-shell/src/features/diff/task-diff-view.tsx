import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from "react";
import {
  useIsMutating,
  useMutation,
  useQueryClient,
} from "@tanstack/react-query";
import { type FileData } from "react-diff-view";
import "react-diff-view/style/index.css";
import "./task-diff-view.css";
import { RemoteContractError, type WorkspaceDiffScope } from "@ora/contracts";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Button,
  ResizableHandle,
  ResizablePanel,
  ResizablePanelGroup,
  type ResizablePanelHandle,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
} from "@ora/ui";
import { IconGitBranch, IconRefresh, IconUpload } from "@tabler/icons-react";
import { useTranslation } from "react-i18next";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import { normalizeDiffPath } from "../../lib/workspace-path";
import { refreshWorkspaceReview } from "../../state/data/workspace-review";
import { refreshWorkspaceDirectories } from "../../state/data/workspace";
import {
  isWorkspaceDiffTooLarge,
  useWorkspaceDiff,
} from "../../state/hooks/use-workspace-diff";
import { useWorkspaceStatus } from "../../state/hooks/use-workspace-status";
import { isAbsoluteWorkspacePath } from "../../lib/workspace-path";
import { useWorkspaceGitAvailability } from "../../state/hooks/use-workspace-git";
import {
  TaskDiffNotGitState,
  TaskDiffOnServerState,
} from "./task-diff-not-git";
import { TaskDiffLargeChanges } from "./task-diff-large-changes";
import { DiffLoadingState, DiffMessage } from "./task-diff-states";
import {
  countChanges,
  DEFER_PARSE_PATCH_CHARS,
  parseTaskDiffSegment,
  splitPatchSegments,
} from "./task-diff-data";
import { diffFilePath, requestedDiffFile } from "./task-diff-file-tree-utils";
import { MemoizedTaskDiffFile, type TaskDiffFileProps } from "./task-diff-file";
import { TaskDiffFileTree } from "./task-diff-file-tree";
import { TaskGitActions } from "./task-git-actions";
import { TaskDiffFocusBody } from "./task-diff-focus-view";
import {
  animatePanelWidth,
  cancelPanelWidthAnimation,
} from "../../lib/panel-motion";

import {
  fileNavigationLocation,
  type FileNavigationLocation,
} from "./task-changes-navigation-context";
import { isDiffScrollAtEnd } from "./task-diff-scroll";
import {
  runDiffFileScroll,
  type DiffFileScrollRunHandle,
} from "./task-diff-scroll-run";
import { TaskDiffScrollArea } from "./task-diff-scroll-area";

/** Matches the changes-panel slide so the file tree toggle feels consistent. */
const FILE_TREE_SLIDE_MS = 180;
const FILE_TREE_WIDTH = 240;
/** Narrowest tree width a user resize settles on; below it the tree collapses. */
const FILE_TREE_MIN_WIDTH = 180;
const FILE_TREE_COLLAPSE_THRESHOLD = FILE_TREE_MIN_WIDTH / 2;

// Share unchanged file objects across refreshes while bounding retained patch text
// independently of the query cache. A patch can outlive the query that delivered it.
const MAX_SEGMENT_CACHE_CHARS = 4 * 1024 * 1024;
const MAX_CACHED_SEGMENTS = 256;
const segmentFileCache = new Map<string, FileData>();
let cachedSegmentChars = 0;

function cachedDiffFile(segment: string) {
  const cached = segmentFileCache.get(segment);
  if (cached !== undefined) {
    segmentFileCache.delete(segment);
    segmentFileCache.set(segment, cached);
    return cached;
  }
  const file = parseTaskDiffSegment(segment);
  if (file === undefined || segment.length > MAX_SEGMENT_CACHE_CHARS)
    return file;
  while (
    cachedSegmentChars + segment.length > MAX_SEGMENT_CACHE_CHARS ||
    segmentFileCache.size >= MAX_CACHED_SEGMENTS
  ) {
    const oldest = segmentFileCache.keys().next().value!;
    segmentFileCache.delete(oldest);
    cachedSegmentChars -= oldest.length;
  }
  segmentFileCache.set(segment, file);
  cachedSegmentChars += segment.length;
  return file;
}

interface TaskDiffViewProps {
  workspaceId: string;
  initialScope?: WorkspaceDiffScope;
  onScopeChange?: (scope: WorkspaceDiffScope) => void;
  /**
   * Whether this workspace has a recorded baseline commit (an isolated task
   * worktree does; a project's main checkout does not). Gates the `Branch`/
   * `Committed` scopes, which compare against that baseline.
   */
  hasBaseline: boolean;
  viewType: TaskDiffViewType;
  fileTreeOpen: boolean;
  fileRequest?: TaskDiffFileRequest;
  toolbar?: ReactNode;
  onFileTreeOpenChange: (open: boolean) => void;
  onFileNotFound?: (path: string, location?: FileNavigationLocation) => void;
  onFileQueued?: (requestId: number) => void;
  onFileLocated?: (requestId: number) => void;
  /** Reports the file currently shown so review layout can persist it. */
  onPreviewPathChange?: (path: string) => void;
}

export type TaskDiffViewType = "unified" | "split";

export interface TaskDiffFileRequest {
  /** Restoring a selection must never navigate away from Changes. */
  restore?: boolean;
  /** A jump during an index write must not resolve from pre-write data. */
  requireFreshMatch?: boolean;
  path: string;
  /** Explicit chat links are relative to the project, saved Git selections to the checkout. */
  workspaceRelative?: boolean;
  requestId: number;
  line?: number;
  /** Inclusive end of a cited range; omitted for a single-line jump. */
  endLine?: number;
  /** Patch side the line numbers belong to; omitted for new-side chat links. */
  side?: "old" | "new";
}

/**
 * A single file with this many changed lines switches to the row-windowed body
 * (see `task-diff-virtualized-file.tsx`), which only runs under the single-file
 * focus body. Auto-focus therefore also triggers when any one file reaches this
 * size, so a lone huge change-set is focused and windowed rather than rendered
 * as one long native table.
 */
const ROW_VIRTUALIZE_MIN_CHANGES = 400;
/**
 * Auto-selects the focused (single-file) body above these sizes. The scroll
 * body maps every file into one DOM list, so a high file count, a large
 * change-set, or a single file big enough to row-window (above
 * `ROW_VIRTUALIZE_MIN_CHANGES`) is what makes the single-file body worth it. A
 * manual toggle sticks for the component lifetime, so `auto` or `scroll` only
 * flips until the user picks; it is not re-evaluated on file count changes.
 */
const FOCUS_MODE_FILE_COUNT = 25;
const FOCUS_MODE_TOTAL_CHANGES = 2000;

/** Renders a task worktree patch. */
export function TaskDiffView({
  workspaceId,
  initialScope,
  onScopeChange,
  onFileQueued,
  onFileLocated,
  hasBaseline,
  viewType,
  fileTreeOpen,
  fileRequest: navigationRequest,
  toolbar,
  onFileTreeOpenChange,
  onFileNotFound: openWorkspaceFile,
  onPreviewPathChange,
}: TaskDiffViewProps) {
  const { i18n, t } = useTranslation();
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const [scope, setScope] = useState<WorkspaceDiffScope>(
    initialScope ?? (hasBaseline ? "branch" : "unstaged"),
  );
  useLayoutEffect(() => {
    onScopeChange?.(scope);
  }, [onScopeChange, scope]);
  const [gitActionsOpen, setGitActionsOpen] = useState(false);
  const [commitMessage, setCommitMessage] = useState("");
  const [pushOpen, setPushOpen] = useState(false);
  const [gitNotice, setGitNotice] = useState<string | null>(null);
  // Diff and status are Git reads; a plain folder (or a list still loading) must not issue them.
  const gitAvailability = useWorkspaceGitAvailability({ workspaceId });
  const gitReadsEnabled = gitAvailability === "available";
  const [fileMode, setFileMode] = useState(false);
  const diffQuery = useWorkspaceDiff(
    workspaceId,
    scope,
    gitReadsEnabled && !fileMode,
  );
  const statusQuery = useWorkspaceStatus(workspaceId, gitReadsEnabled);
  const prefix = statusQuery.data?.workspacePrefix;
  // A failed initial status read leaves the project prefix unknown. Keep
  // the link pending until retry instead of matching a same-named root file.
  const awaitingPrefix =
    gitReadsEnabled && !hasBaseline && statusQuery.data === undefined;
  // Index writes include the subsequent status and patch refresh. A fresh
  // jump must not consume the old patch, even across a wide-panel remount.
  const indexKey = ["workspace-index", workspaceId] as const;
  const indexPending = useIsMutating({ mutationKey: indexKey }) > 0;
  // A successful write can leave stale data if the following read fails.
  // Only jumps queued during that write require a fresh match on retry.
  const requireFreshMatch =
    navigationRequest?.requireFreshMatch && !navigationRequest.restore;
  useLayoutEffect(() => {
    if (
      indexPending &&
      navigationRequest &&
      !navigationRequest.restore &&
      !requireFreshMatch
    ) {
      onFileQueued?.(navigationRequest.requestId);
    }
  }, [indexPending, navigationRequest, onFileQueued, requireFreshMatch]);
  const fileRequest = useMemo(() => {
    if (indexPending && !navigationRequest?.restore) return undefined;
    if (
      !navigationRequest?.workspaceRelative ||
      isAbsoluteWorkspacePath(navigationRequest.path)
    )
      return navigationRequest;
    if (awaitingPrefix) return undefined;
    if (!prefix) return navigationRequest;
    const relative = navigationRequest.path
      .replaceAll("\\", "/")
      .replace(/^\.\//, "");
    return { ...navigationRequest, path: prefix + "/" + relative };
  }, [navigationRequest, prefix, awaitingPrefix, indexPending]);
  const onFileNotFound = useMemo(() => {
    if (!prefix || !openWorkspaceFile) return openWorkspaceFile;
    const base = prefix + "/";
    return (path: string, location?: FileNavigationLocation) => {
      if (path.startsWith(base))
        openWorkspaceFile(path.slice(base.length), location);
      else if (isAbsoluteWorkspacePath(path)) openWorkspaceFile(path, location);
    };
  }, [openWorkspaceFile, prefix]);
  // A disabled diff query never reports loading, so a list still being checked must count too,
  // or a chat jump would resolve against an empty patch and bounce to Files.
  const diffPending = diffQuery.isLoading || gitAvailability === "checking";
  const sizeError = isWorkspaceDiffTooLarge(diffQuery.error);
  const viewFilesButtonRef = useRef<HTMLButtonElement>(null);
  const returnToChangesRef = useRef<HTMLButtonElement>(null);
  const refreshButtonRef = useRef<HTMLButtonElement>(null);
  const moveModeFocus = useRef(false);
  const returningToPatch = useRef(false);
  const changeFileMode = (nextMode: boolean) => {
    returningToPatch.current = !nextMode;
    moveModeFocus.current = true;
    setFileMode(nextMode);
  };
  useLayoutEffect(() => {
    if (!moveModeFocus.current) return;
    moveModeFocus.current = false;
    const next = fileMode
      ? returnToChangesRef.current
      : (viewFilesButtonRef.current ?? refreshButtonRef.current);
    next?.focus();
  }, [fileMode]);
  const stagedByPath = useMemo(() => {
    const staged = new Set<string>();
    for (const entry of statusQuery.data?.entries ?? []) {
      if (entry.isStaged) staged.add(entry.path);
    }
    return staged;
  }, [statusQuery.data?.entries]);
  const [selectedFilePath, setSelectedFilePath] = useState<string | null>(null);
  const [appliedFileRequestId, setAppliedFileRequestId] = useState<
    number | null
  >(null);
  // Jump wash is a locate-then-read cue. Storing the dismissed requestId
  // (instead of a boolean reset in an effect) lets the next chat jump paint
  // again as soon as requestId changes.
  const [dismissedJumpRequestId, setDismissedJumpRequestId] = useState<
    number | null
  >(null);
  const jumpHighlightDismissed =
    fileRequest !== undefined &&
    fileRequest.requestId === dismissedJumpRequestId;
  /**
   * Shared jump-wash dismissal: a left-click on a non-cited, non-chrome region
   * clears the highlighted jump so the next chat citation can repaint. Used by
   * both the continuous scroll body and the single-file focus body (windowed),
   * so clicking elsewhere in the diff always dismisses the highlight.
   */
  const dismissJumpHighlight = useCallback(
    (event: React.MouseEvent) => {
      if (
        event.button !== 0 ||
        jumpHighlightDismissed ||
        fileRequest?.line === undefined ||
        !(event.target instanceof Element)
      ) {
        return;
      }
      const onCitedRow =
        event.target.closest(".diff-code-selected, .diff-selected") !== null;
      const onChrome = event.target.closest("button") !== null;
      if (!onCitedRow && !onChrome) {
        setDismissedJumpRequestId(fileRequest.requestId);
      }
    },
    [fileRequest, jumpHighlightDismissed],
  );
  // Stable so passing it into `MemoizedTaskDiffFile` does not defeat its memo:
  // an inline arrow would change identity on every render and force every
  // mounted file to re-render its expensive `<Diff>` subtree.
  const openFileTree = useCallback(() => {
    onFileTreeOpenChange(true);
  }, [onFileTreeOpenChange]);
  // Last tree-click flash. It is never cleared by a timer: the overlay fades
  // to transparent via `animation-fill-mode`, and re-clicking re-keys it to
  // replay — so a click on an already-visible file still gets feedback.
  const [fileFlash, setFileFlash] = useState<{
    path: string;
    seq: number;
  } | null>(null);
  const scrollContainerRef = useRef<HTMLDivElement | null>(null);
  const fileElementsRef = useRef(new Map<string, HTMLDivElement>());
  const fileTreePanelRef = useRef<ResizablePanelHandle | null>(null);
  const fileTreeAnimationRef = useRef<number | null>(null);
  const fileTreeWidthRef = useRef(FILE_TREE_WIDTH);
  // The single scroll run that currently owns the viewport. While it is set
  // the scroll spy stands down, so the run's own scroll events and the layout
  // shifts it triggers cannot steal the selection mid-flight.
  const activeScrollRunRef = useRef<DiffFileScrollRunHandle | null>(null);
  /** File request whose jump scroll already started, deduplicating effect re-runs. */
  const jumpScrollRequestIdRef = useRef<number | null>(null);
  const onPreviewPathChangeRef = useRef(onPreviewPathChange);
  /** Last path reported upward, so repeat notifications collapse to one call. */
  const notifiedPreviewPathRef = useRef<string | null>(null);

  useEffect(() => {
    onPreviewPathChangeRef.current = onPreviewPathChange;
  });

  /**
   * Reports the previewed file to the review layout.
   *
   * Must stay callable from plain event/effect code only — never from a
   * `setState` updater, which React may re-run and which must not touch another
   * component's state.
   */
  const notifyPreviewPath = useCallback((path: string) => {
    if (notifiedPreviewPathRef.current === path) return;
    notifiedPreviewPathRef.current = path;
    onPreviewPathChangeRef.current?.(path);
  }, []);

  // When the patch fits again, focus the file the user just reviewed.
  const rememberFilePreview = useCallback(
    (path: string) => {
      setSelectedFilePath(path);
      notifyPreviewPath(path);
    },
    [notifyPreviewPath],
  );

  // Let the toolbar paint before the first expensive parse, including when the
  // patch arrives asynchronously instead of being available at mount.
  const diff = diffQuery.data;
  const patch = !fileMode && diff?.kind === "patch" ? diff.patch : "";
  const [largeParseReady, setLargeParseReady] = useState(false);
  const parseDeferred =
    patch.length > DEFER_PARSE_PATCH_CHARS && !largeParseReady;
  useEffect(() => {
    if (!parseDeferred) return;
    const timer = setTimeout(() => setLargeParseReady(true), 0);
    return () => clearTimeout(timer);
  }, [parseDeferred]);

  const files = useMemo(() => {
    if (patch.length === 0 || parseDeferred) return [];
    return splitPatchSegments(patch).flatMap(
      (segment) => cachedDiffFile(segment) ?? [],
    );
  }, [patch, parseDeferred]);
  const filePaths = useMemo(() => files.map(diffFilePath), [files]);
  const stats = useMemo(() => countChanges(files), [files]);
  const changedFilesLabel = t("diff.changedFilesLabel", {
    defaultValue:
      i18n.resolvedLanguage === "en-US" ? "changed files" : "个变更文件",
  });
  const activeFilePath =
    filePaths.length === 0
      ? ""
      : filePaths.some((path) => path === selectedFilePath)
        ? selectedFilePath!
        : filePaths[0]!;

  /**
   * View mode is driven entirely by the diff size: a large change-set (many
   * files, many changed lines, or one file big enough to row-window) uses the
   * single-file focus body, otherwise the continuous scroll body. The focus
   * body windows a huge file into native chunk hunks, so it is the only layout
   * that stays fast for a big diff; the scroll body mounts every file as one
   * full table and cannot window per-file. Derived (not ref-stored) so the
   * deferred parse flip below also gates the mode correctly.
   */
  const largestFileChanges = useMemo(
    () =>
      files.reduce(
        (max, file) =>
          Math.max(
            max,
            file.hunks.reduce((total, hunk) => total + hunk.changes.length, 0),
          ),
        0,
      ),
    [files],
  );
  const autoFocus =
    files.length > FOCUS_MODE_FILE_COUNT ||
    stats.additions + stats.deletions > FOCUS_MODE_TOTAL_CHANGES ||
    largestFileChanges > ROW_VIRTUALIZE_MIN_CHANGES;
  const isFocusMode = autoFocus;
  const focusFile =
    isFocusMode && activeFilePath !== ""
      ? (files.find((file) => diffFilePath(file) === activeFilePath) ?? null)
      : null;

  const requestedFilePath = useMemo(() => {
    if (!fileRequest) return undefined;
    const match = requestedDiffFile(files, fileRequest.path, diffFilePath);
    return match && diffFilePath(match);
  }, [files, fileRequest]);
  // A failed refresh can still leave a usable patch. Resolve cached matches,
  // but wait for a successful read before deciding that a path is missing.
  // A main checkout splits index and working-tree edits. Only retry an
  // explicit jump once and only when Git status confirms the other scope.
  const [retryId, setRetryId] = useState<number>();
  const retryScope = useCallback(
    (request: TaskDiffFileRequest) => {
      if (
        hasBaseline ||
        request.restore ||
        retryId === request.requestId ||
        (scope !== "unstaged" && scope !== "staged")
      )
        return null;
      if (statusQuery.isFetching) return "pending";
      const path = normalizeDiffPath(request.path);
      const other = scope === "unstaged" ? "staged" : "unstaged";
      return statusQuery.data?.entries.some(
        (entry) =>
          entry.path === path && (other === "unstaged" || entry.isStaged),
      )
        ? other
        : null;
    },
    [hasBaseline, retryId, scope, statusQuery.data, statusQuery.isFetching],
  );
  const canApplyFileRequest =
    !diffPending &&
    !fileMode &&
    !parseDeferred &&
    ((!requireFreshMatch && requestedFilePath !== undefined) ||
      (diffQuery.error === null && !diffQuery.isFetching) ||
      gitAvailability === "notRepository" ||
      gitAvailability === "onServer");
  if (
    fileRequest !== undefined &&
    canApplyFileRequest &&
    fileRequest.requestId !== appliedFileRequestId
  ) {
    const retry =
      requestedFilePath === undefined ? retryScope(fileRequest) : null;
    if (retry === null) {
      setAppliedFileRequestId(fileRequest.requestId);
      if (requestedFilePath !== undefined)
        setSelectedFilePath(requestedFilePath);
    } else if (retry !== "pending") {
      setRetryId(fileRequest.requestId);
      setScope(retry);
    }
  }

  useLayoutEffect(() => {
    if (fileRequest === undefined || diffPending) return;
    if (fileRequest.requestId !== appliedFileRequestId) return;
    if (requestedFilePath !== undefined) {
      notifyPreviewPath(requestedFilePath);
    }
  }, [
    appliedFileRequestId,
    diffPending,
    fileRequest,
    notifyPreviewPath,
    requestedFilePath,
  ]);

  /**
   * Scrolls `path` to the top of the Changes viewport and keeps re-aligning it
   * while virtualized placeholders take their real height. The run holds the
   * scroll spy until it settles — or the user takes over — so neither the
   * run's own scroll events nor late layout shifts can move the selection
   * elsewhere. A new run always replaces the previous one.
   */
  const startScrollRun = useCallback((path: string) => {
    activeScrollRunRef.current?.cancel();
    const run = runDiffFileScroll({
      getRoot: () => scrollContainerRef.current,
      getTarget: () => fileElementsRef.current.get(path),
      onArrived: () => {
        if (activeScrollRunRef.current === run) {
          activeScrollRunRef.current = null;
        }
      },
      onInterrupted: () => {
        if (activeScrollRunRef.current === run) {
          activeScrollRunRef.current = null;
        }
      },
    });
    activeScrollRunRef.current = run;
  }, []);

  // A run outliving this panel must not keep scrolling against detached nodes.
  useEffect(() => () => activeScrollRunRef.current?.cancel(), []);

  /** Selects a changed file; in scroll mode also aligns its header with the top. */
  const selectFile = useCallback(
    (path: string) => {
      setSelectedFilePath(path);
      notifyPreviewPath(path);
      if (!isFocusMode) startScrollRun(path);
      setFileFlash((current) => ({ path, seq: (current?.seq ?? 0) + 1 }));
    },
    [isFocusMode, notifyPreviewPath, startScrollRun],
  );

  useLayoutEffect(() => {
    if (
      returningToPatch.current &&
      !fileMode &&
      !diffPending &&
      !parseDeferred
    ) {
      returningToPatch.current = false;
      if (
        !isFocusMode &&
        activeFilePath &&
        activeFilePath === selectedFilePath
      ) {
        if (fileRequest && fileRequest.requestId === appliedFileRequestId)
          jumpScrollRequestIdRef.current = fileRequest.requestId;
        startScrollRun(activeFilePath);
        return;
      }
    }
    if (isFocusMode) return;
    if (fileRequest === undefined || diffPending) return;
    if (fileRequest.requestId !== appliedFileRequestId) return;
    // One jump per request: the run itself owns retries, so selection changes
    // and refetch-driven list identity changes must not re-jump the viewport
    // to an old request's path (they would yank the user away from wherever
    // they scrolled — visible as a double run when tree-clicking the very
    // file a restored request points at).
    if (jumpScrollRequestIdRef.current === fileRequest.requestId) return;
    if (
      requestedFilePath === undefined ||
      requestedFilePath !== selectedFilePath
    )
      return;
    jumpScrollRequestIdRef.current = fileRequest.requestId;
    startScrollRun(requestedFilePath);
  }, [
    activeFilePath,
    fileMode,
    parseDeferred,
    appliedFileRequestId,
    diffPending,
    fileRequest,
    isFocusMode,
    requestedFilePath,
    selectedFilePath,
    startScrollRun,
  ]);

  // A chat jump is a one-shot navigation across refreshes, scopes and both
  // review modes. Staging or reverting the target must not reopen Files.
  const resolvedRequestId = useRef<number | undefined>(undefined);
  const resolveRequest = useCallback(
    (request: TaskDiffFileRequest, result: "found" | "missing") => {
      if (resolvedRequestId.current === request.requestId) return;
      resolvedRequestId.current = request.requestId;
      if (request.restore) return;
      if (result === "found") onFileLocated?.(request.requestId);
      else onFileNotFound?.(request.path, fileNavigationLocation(request));
    },
    [onFileLocated, onFileNotFound],
  );
  const resolveListedRequest = useCallback(
    (request: TaskDiffFileRequest, result: "found" | "missing") => {
      if (resolvedRequestId.current === request.requestId) return true;
      if (result === "missing") {
        const retry = retryScope(request);
        if (retry === "pending") return false;
        if (retry !== null) {
          setRetryId(request.requestId);
          setScope(retry);
          return true;
        }
      }
      setAppliedFileRequestId(request.requestId);
      resolveRequest(request, result);
      return true;
    },
    [resolveRequest, retryScope],
  );
  useEffect(() => {
    if (
      !fileRequest ||
      !canApplyFileRequest ||
      fileRequest.requestId !== appliedFileRequestId
    )
      return;
    if (requestedFilePath !== undefined) resolveRequest(fileRequest, "found");
    else resolveRequest(fileRequest, "missing");
  }, [
    fileRequest,
    appliedFileRequestId,
    requestedFilePath,
    canApplyFileRequest,
    resolveRequest,
  ]);

  useEffect(() => {
    // The tree panel mounts collapsed alongside the diff, so toggling (or a late
    // mount once the patch arrives) slides it instead of snapping the diff width.
    cancelPanelWidthAnimation(fileTreeAnimationRef);
    animatePanelWidth({
      animationRef: fileTreeAnimationRef,
      duration: FILE_TREE_SLIDE_MS,
      panel: fileTreePanelRef.current,
      targetWidth: fileTreeOpen ? FILE_TREE_WIDTH : 0,
    });
  }, [fileTreeOpen, files.length]);

  // Never let a pending slide write to a panel that already left the tree.
  useEffect(() => () => cancelPanelWidthAnimation(fileTreeAnimationRef), []);

  /** Snaps an undersized tree after release so direct dragging stays linear. */
  const settleFileTreeAfterResize = useCallback(() => {
    const width = fileTreeWidthRef.current;
    if (width <= 0 || width >= FILE_TREE_MIN_WIDTH) return;
    cancelPanelWidthAnimation(fileTreeAnimationRef);
    animatePanelWidth({
      animationRef: fileTreeAnimationRef,
      duration: FILE_TREE_SLIDE_MS,
      panel: fileTreePanelRef.current,
      targetWidth:
        width < FILE_TREE_COLLAPSE_THRESHOLD ? 0 : FILE_TREE_MIN_WIDTH,
    });
  }, []);

  useEffect(() => {
    if (isFocusMode) return;
    const root = scrollContainerRef.current;
    if (root === null || filePaths.length === 0) return;
    let frame: number | null = null;
    const updateActiveFile = () => {
      // A programmatic jump owns the viewport until it settles; skipping (not
      // consuming anything) keeps its own scroll events and the layout shifts
      // they trigger from moving the selection mid-flight.
      if (activeScrollRunRef.current !== null) return;
      if (frame !== null) return;
      frame = requestAnimationFrame(() => {
        frame = null;
        let activePath = filePaths[0]!;
        if (isDiffScrollAtEnd(root)) {
          activePath = filePaths.at(-1)!;
        } else {
          const rootTop = root.getBoundingClientRect().top;
          for (const path of filePaths) {
            const element = fileElementsRef.current.get(path);
            if (
              element === undefined ||
              element.getBoundingClientRect().top > rootTop + 48
            )
              break;
            activePath = path;
          }
        }
        // Notify outside the updater: updaters must be pure, and this one
        // would otherwise setState on the parent review layout.
        notifyPreviewPath(activePath);
        setSelectedFilePath((currentPath) =>
          currentPath === activePath ? currentPath : activePath,
        );
      });
    };

    root.addEventListener("scroll", updateActiveFile, { passive: true });
    return () => {
      root.removeEventListener("scroll", updateActiveFile);
      if (frame !== null) cancelAnimationFrame(frame);
    };
  }, [filePaths, isFocusMode, notifyPreviewPath]);

  const commitChanges = useMutation({
    mutationKey: indexKey,
    mutationFn: async (message: string) => {
      const response = await client.workspace.commitChanges({
        workspaceId,
        message,
      });
      await refreshWorkspaceReview(queryClient, workspaceId);
      return response;
    },
    onSuccess: (response) => {
      setGitActionsOpen(false);
      setCommitMessage("");
      setGitNotice(t("diff.commitSucceeded", { summary: response.summary }));
      // A baseline-less workspace has no fixed "committed" comparison to show;
      // its remaining uncommitted changes are still the most useful view.
      setScope(hasBaseline ? "committed" : "unstaged");
    },
  });
  const pushBranch = useMutation({
    mutationFn: () => client.workspace.pushBranch({ workspaceId }),
    onSuccess: (response) => {
      setPushOpen(false);
      setGitNotice(
        t("diff.pushSucceeded", {
          branch: response.branchName,
          remote: response.remoteName,
        }),
      );
    },
  });
  const commitAndPush = async () => {
    const message = commitMessage.trim();
    if (message === "") return;
    pushBranch.reset();
    setGitNotice(null);
    await commitChanges.mutateAsync(message);
    await pushBranch.mutateAsync();
  };
  // Keep refresh inside each operation so a workspace switch cannot retarget an
  // in-flight write's cache refresh through updated mutation observer callbacks.
  const stageOne = useMutation({
    mutationKey: indexKey,
    mutationFn: async (path: string) => {
      await client.workspace.stageChanges({ workspaceId, paths: [path] });
      await refreshWorkspaceReview(queryClient, workspaceId);
    },
  });
  const unstageOne = useMutation({
    mutationKey: indexKey,
    mutationFn: async (path: string) => {
      await client.workspace.unstageChanges({ workspaceId, paths: [path] });
      await refreshWorkspaceReview(queryClient, workspaceId);
    },
  });
  const stageAll = useMutation({
    mutationKey: indexKey,
    mutationFn: async () => {
      await client.workspace.stageChanges({ workspaceId, paths: [] });
      await refreshWorkspaceReview(queryClient, workspaceId);
    },
  });
  const unstageAll = useMutation({
    mutationKey: indexKey,
    mutationFn: async () => {
      await client.workspace.unstageChanges({
        workspaceId,
        paths: [...stagedByPath],
      });
      await refreshWorkspaceReview(queryClient, workspaceId);
    },
  });
  // The list probes the folder only when it is fetched, so a `.git` removed while this panel is
  // open first shows up as a refusal here. Re-probing lets the panel switch to its explanation
  // instead of offering a retry that can only fail again.
  const notGitRefusal = [
    diffQuery.error,
    statusQuery.error,
    commitChanges.error,
    pushBranch.error,
    stageOne.error,
    unstageOne.error,
    stageAll.error,
    unstageAll.error,
  ].find(
    (error) =>
      error instanceof RemoteContractError &&
      error.code === "workspace_not_git_repository",
  );
  useEffect(() => {
    if (notGitRefusal !== undefined) {
      void refreshWorkspaceDirectories(queryClient);
    }
  }, [notGitRefusal, queryClient]);

  const gitActions = (
    <TaskGitActions
      open={gitActionsOpen}
      message={commitMessage}
      stagedCount={stagedByPath.size}
      pending={
        commitChanges.isPending ||
        pushBranch.isPending ||
        stageAll.isPending ||
        unstageAll.isPending ||
        stageOne.isPending ||
        unstageOne.isPending
      }
      onOpenChange={(open) => {
        if (open) {
          commitChanges.reset();
          pushBranch.reset();
          setGitNotice(null);
        }
        setGitActionsOpen(open);
      }}
      onMessageChange={setCommitMessage}
      onStageAll={() => stageAll.mutate()}
      onUnstageAll={() => unstageAll.mutate()}
      onCommit={() => {
        setGitNotice(null);
        void commitChanges.mutateAsync(commitMessage.trim());
      }}
      onCommitAndPush={() => void commitAndPush()}
      onPush={() => {
        pushBranch.reset();
        setGitNotice(null);
        setGitActionsOpen(false);
        setPushOpen(true);
      }}
    />
  );

  const refresh = async () => {
    await refreshWorkspaceReview(queryClient, workspaceId);
  };

  if (gitAvailability === "notRepository") {
    return <TaskDiffNotGitState toolbar={toolbar} />;
  }
  if (gitAvailability === "onServer") {
    return <TaskDiffOnServerState toolbar={toolbar} />;
  }

  const blockingError =
    diffQuery.error !== null && diff === undefined && !fileMode;
  const refreshError = !fileMode && diff !== undefined ? diffQuery.error : null;
  const viewFilesAction = (
    <Button
      size="sm"
      variant="outline"
      ref={viewFilesButtonRef}
      onClick={() => changeFileMode(true)}
    >
      {t("diff.viewByFile")}
    </Button>
  );
  const reviewError =
    refreshError ??
    commitChanges.error ??
    pushBranch.error ??
    stageOne.error ??
    unstageOne.error ??
    stageAll.error ??
    unstageAll.error ??
    statusQuery.error;

  return (
    <section
      className="relative flex h-full min-h-0 flex-1 flex-col overflow-hidden bg-background"
      aria-label={t("diff.taskChanges")}
      aria-busy={diffPending || diffQuery.isFetching}
    >
      <header className="ora-diff-toolbar flex min-h-12 min-w-0 shrink-0 flex-nowrap items-center gap-2 overflow-hidden border-b border-border px-3 py-2 sm:px-4">
        {diff !== undefined && !fileMode && (
          <div className="ora-diff-toolbar__summary flex shrink-0 items-center gap-2 whitespace-nowrap">
            <span className="text-xs font-semibold">{files.length}</span>
            <span className="ora-diff-toolbar__summary-label text-xs font-semibold">
              {changedFilesLabel}
            </span>
            <span className="text-xs font-medium text-emerald-600">
              +{stats.additions}
            </span>
            <span className="text-xs font-medium text-red-600">
              −{stats.deletions}
            </span>
          </div>
        )}
        {gitReadsEnabled && (diff !== undefined || fileMode) && gitActions}
        <div className="ora-diff-toolbar__scope-group flex h-8 shrink-0 items-center gap-0.5 rounded-lg bg-muted/50 p-0.5">
          <Select
            value={scope}
            onValueChange={(value) => {
              if (value === null) return;
              setScope(value as WorkspaceDiffScope);
            }}
          >
            <SelectTrigger
              className="ora-diff-toolbar__scope-trigger h-7 w-20 gap-0.5 border-0 bg-transparent px-1 text-xs shadow-none hover:bg-background/70"
              aria-label={t("diff.scope")}
            >
              <IconGitBranch className="size-3.5 text-muted-foreground" />
              <span className="ora-diff-toolbar__scope-label min-w-0 flex-1 truncate text-left">
                {t(`diff.scope${scope[0]!.toUpperCase()}${scope.slice(1)}`)}
              </span>
            </SelectTrigger>
            <SelectContent align="start">
              {hasBaseline && (
                <SelectItem value="branch">{t("diff.scopeBranch")}</SelectItem>
              )}
              <SelectItem value="unstaged">
                {t("diff.scopeUnstaged")}
              </SelectItem>
              <SelectItem value="staged">{t("diff.scopeStaged")}</SelectItem>
              {hasBaseline && (
                <SelectItem value="committed">
                  {t("diff.scopeCommitted")}
                </SelectItem>
              )}
            </SelectContent>
          </Select>
          <span className="h-4 w-px bg-border/70" aria-hidden="true" />
          <Button
            size="icon-sm"
            variant="ghost"
            className="ora-diff-toolbar__refresh size-7"
            aria-label={t("diff.refresh")}
            ref={refreshButtonRef}
            onClick={() => void refresh()}
          >
            <IconRefresh
              className={diffQuery.isFetching ? "animate-spin" : ""}
            />
          </Button>
        </div>
        <div className="flex-1" />
        <div className="ora-diff-toolbar__view-controls flex min-w-0 shrink items-center gap-0.5">
          {toolbar}
        </div>
      </header>
      {diffQuery.isFetching && (
        <div
          role="status"
          aria-label={t("diff.refreshing")}
          className="pointer-events-none relative z-20 h-0 shrink-0"
        >
          <span className="ora-diff-progress absolute inset-x-0 top-0 block h-px w-1/3 bg-primary/70" />
        </div>
      )}
      {fileMode && (
        <div className="flex justify-end border-b px-3 py-1">
          <Button
            size="sm"
            variant="ghost"
            ref={returnToChangesRef}
            onClick={() => changeFileMode(false)}
          >
            {t("diff.returnToChanges")}
          </Button>
        </div>
      )}
      {!fileMode && diff?.kind === "patch" && diff.contextLimited && (
        <div className="border-b px-3 py-2 text-xs text-muted-foreground">
          {t("diff.contextLimited")}
        </div>
      )}
      {reviewError !== null && (
        <div
          role="alert"
          className="flex items-center justify-between gap-2 border-b border-destructive/20 bg-destructive/10 px-4 py-2 text-xs text-destructive"
        >
          <div>
            {localizeContractError(reviewError, t)}
            {refreshError !== null && <div>{t("diff.cachedPatch")}</div>}
            {refreshError !== null &&
              fileRequest !== undefined &&
              !canApplyFileRequest &&
              fileRequest.requestId !== appliedFileRequestId && (
                <div>
                  {t(
                    sizeError
                      ? "diff.pendingFileRequestByFile"
                      : "diff.pendingFileRequest",
                    { path: fileRequest.path },
                  )}
                </div>
              )}
          </div>
          {refreshError !== null &&
            (sizeError ? (
              viewFilesAction
            ) : (
              <Button
                size="sm"
                variant="outline"
                onClick={() => void refresh()}
              >
                {t("diff.retry")}
              </Button>
            ))}
        </div>
      )}
      {gitNotice !== null && (
        <div
          role="status"
          className="border-b border-emerald-500/20 bg-emerald-500/10 px-4 py-2 text-xs text-emerald-700"
        >
          {gitNotice}
        </div>
      )}

      <div
        className={`flex min-h-0 flex-1 transition-opacity duration-150 ${
          diffQuery.isPlaceholderData ? "opacity-70" : "opacity-100"
        }`}
      >
        {diffPending && !fileMode ? (
          <DiffLoadingState />
        ) : fileMode ? (
          <TaskDiffLargeChanges
            key={scope}
            workspaceId={workspaceId}
            scope={scope}
            viewType={viewType}
            fileRequest={fileRequest}
            onOpenFile={onFileNotFound}
            requireFreshMatch={requireFreshMatch}
            onResolveRequest={resolveListedRequest}
            onPreviewPathChange={rememberFilePreview}
          />
        ) : blockingError ? (
          <DiffMessage
            title={t("diff.loadError")}
            detail={
              <>
                {localizeContractError(diffQuery.error, t)}
                {sizeError &&
                  fileRequest !== undefined &&
                  fileRequest.requestId !== appliedFileRequestId && (
                    <span className="mt-1 block">
                      {t("diff.pendingFileRequestByFile", {
                        path: fileRequest.path,
                      })}
                    </span>
                  )}
              </>
            }
            action={
              sizeError ? (
                viewFilesAction
              ) : (
                <Button
                  size="sm"
                  variant="outline"
                  onClick={() => void refresh()}
                >
                  <IconRefresh />
                  {t("diff.retry")}
                </Button>
              )
            }
          />
        ) : files.length === 0 ? (
          parseDeferred ? (
            <DiffLoadingState />
          ) : (
            <DiffMessage
              title={t("diff.noChanges")}
              detail={t("diff.noChangesDetail")}
            />
          )
        ) : (
          <ResizablePanelGroup
            orientation="horizontal"
            onLayoutChanged={(_layout, meta) => {
              if (meta.isUserInteraction) settleFileTreeAfterResize();
            }}
          >
            <ResizablePanel
              id="task-diff-content"
              className="flex min-h-0 overflow-hidden"
              style={{ height: "100%", overflow: "hidden" }}
              minSize={280}
            >
              {isFocusMode ? (
                <TaskDiffFocusBody
                  file={focusFile}
                  viewType={viewType}
                  fileTreeOpen={fileTreeOpen}
                  onExpandFileTree={openFileTree}
                  onDismissJumpHighlight={dismissJumpHighlight}
                  fileFlash={
                    fileFlash?.path === activeFilePath ? fileFlash : null
                  }
                  targetLine={
                    !jumpHighlightDismissed &&
                    fileRequest !== undefined &&
                    focusFile !== null &&
                    requestedFilePath === activeFilePath
                      ? fileRequest.line
                      : undefined
                  }
                  targetEndLine={
                    !jumpHighlightDismissed &&
                    fileRequest !== undefined &&
                    focusFile !== null &&
                    requestedFilePath === activeFilePath
                      ? fileRequest.endLine
                      : undefined
                  }
                  targetSide={
                    !jumpHighlightDismissed &&
                    fileRequest !== undefined &&
                    focusFile !== null &&
                    requestedFilePath === activeFilePath
                      ? fileRequest.side
                      : undefined
                  }
                />
              ) : (
                <TaskDiffScrollArea
                  viewportRef={scrollContainerRef}
                  onMouseDown={dismissJumpHighlight}
                >
                  <div className="flex w-full flex-col pb-6 pl-4">
                    {files.map((file, fileIndex) => {
                      const path = diffFilePath(file);
                      return (
                        <div
                          key={`${file.oldPath}-${file.newPath}-${fileIndex}`}
                          ref={(element) => {
                            if (element === null)
                              fileElementsRef.current.delete(path);
                            else fileElementsRef.current.set(path, element);
                          }}
                          data-diff-path={path}
                          className="relative scroll-mt-0"
                        >
                          <TaskDiffFileViewport
                            file={file}
                            viewType={viewType}
                            fileTreeOpen={fileTreeOpen}
                            onExpandFileTree={openFileTree}
                            targetLine={
                              !jumpHighlightDismissed &&
                              fileRequest !== undefined &&
                              requestedFilePath === path
                                ? fileRequest.line
                                : undefined
                            }
                            targetEndLine={
                              !jumpHighlightDismissed &&
                              fileRequest !== undefined &&
                              requestedFilePath === path
                                ? fileRequest.endLine
                                : undefined
                            }
                            targetSide={
                              !jumpHighlightDismissed &&
                              fileRequest !== undefined &&
                              requestedFilePath === path
                                ? fileRequest.side
                                : undefined
                            }
                            rootRef={scrollContainerRef}
                            forceRender={activeFilePath === path}
                          />
                          {fileFlash?.path === path && (
                            <div
                              key={fileFlash.seq}
                              aria-hidden="true"
                              className="ora-diff-file-flash"
                            />
                          )}
                        </div>
                      );
                    })}
                  </div>
                </TaskDiffScrollArea>
              )}
            </ResizablePanel>
            <ResizableHandle
              withHandle
              aria-label={t("diff.resizeFileTree")}
              title={t("diff.resizeFileTree")}
              // Always visible so a collapsed tree can be dragged back open.
              className="z-10 transition-colors hover:bg-ring focus-visible:bg-ring"
              onPointerDown={() =>
                cancelPanelWidthAnimation(fileTreeAnimationRef)
              }
            />
            <ResizablePanel
              id="task-diff-files"
              panelRef={fileTreePanelRef}
              className="flex min-h-0 overflow-hidden"
              style={{ height: "100%", overflow: "hidden" }}
              defaultSize={fileTreeOpen ? FILE_TREE_WIDTH : 0}
              // A pixel min would snap scripted slides onto it; the settle
              // callback restores the effective minimum after the user lets go.
              minSize={1}
              maxSize={400}
              collapsible
              collapsedSize={0}
              groupResizeBehavior="preserve-pixel-size"
              onResize={(size) => {
                fileTreeWidthRef.current = size.inPixels;
                // Scripted slides (and lagging observer deliveries) report
                // transient sizes; only settled ones may flip the toolbar state,
                // or the toggle fights the slide and the tree won't reopen.
                if (fileTreeAnimationRef.current !== null) return;
                const open = size.inPixels > 0;
                if (open !== fileTreeOpen) onFileTreeOpenChange(open);
              }}
            >
              {fileTreeOpen && (
                <TaskDiffFileTree
                  files={files}
                  selectedPath={activeFilePath}
                  stagedByPath={stagedByPath}
                  onToggleStage={(path) => {
                    if (stagedByPath.has(path)) {
                      unstageOne.mutate(path);
                    } else {
                      stageOne.mutate(path);
                    }
                  }}
                  stagingPending={stageOne.isPending || unstageOne.isPending}
                  onSelect={selectFile}
                  onCollapse={() => onFileTreeOpenChange(false)}
                />
              )}
            </ResizablePanel>
          </ResizablePanelGroup>
        )}
      </div>
      <PushBranchDialog
        open={pushOpen}
        pending={pushBranch.isPending}
        error={pushBranch.error}
        onOpenChange={setPushOpen}
        onPush={() => pushBranch.mutateAsync()}
      />
    </section>
  );
}

interface PushBranchDialogProps {
  open: boolean;
  pending: boolean;
  error: Error | null;
  onOpenChange: (open: boolean) => void;
  onPush: () => Promise<unknown>;
}

/** Confirms the network-visible push before publishing the task branch to origin. */
function PushBranchDialog({
  open,
  pending,
  error,
  onOpenChange,
  onPush,
}: PushBranchDialogProps) {
  const { t } = useTranslation();
  return (
    <AlertDialog
      open={open}
      onOpenChange={(nextOpen) => !pending && onOpenChange(nextOpen)}
    >
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{t("diff.pushDialogTitle")}</AlertDialogTitle>
          <AlertDialogDescription>
            {t("diff.pushDialogDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        {error !== null && (
          <p className="text-xs text-destructive">
            {localizeContractError(error, t)}
          </p>
        )}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={pending}>
            {t("common.cancel")}
          </AlertDialogCancel>
          <AlertDialogAction disabled={pending} onClick={() => void onPush()}>
            <IconUpload />
            {pending ? t("diff.pushing") : t("diff.push")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

interface TaskDiffFileViewportProps extends TaskDiffFileProps {
  rootRef: RefObject<HTMLDivElement | null>;
  forceRender: boolean;
}

/** Placeholder height for a not-yet-rendered diff, close enough to avoid scroll jumps. */
function diffFileEstimatedHeight(file: FileData): number {
  return Math.max(
    72,
    48 +
      file.hunks.reduce((total, hunk) => total + hunk.changes.length, 0) * 24,
  );
}

/** Mounts nearby diff files on demand so large patches do not create one large DOM tree at once. */
function TaskDiffFileViewport({
  rootRef,
  forceRender,
  file,
  ...fileProps
}: TaskDiffFileViewportProps) {
  const elementRef = useRef<HTMLDivElement | null>(null);
  const supportsIntersectionObserver =
    typeof IntersectionObserver !== "undefined";
  const [isNearViewport, setIsNearViewport] = useState(
    () => forceRender || !supportsIntersectionObserver,
  );
  const shouldRender = forceRender || isNearViewport;
  const estimatedHeight = useMemo(() => diffFileEstimatedHeight(file), [file]);

  useEffect(() => {
    if (shouldRender) return;

    const element = elementRef.current;
    const root = rootRef.current;
    if (element === null || root === null) {
      const frame = requestAnimationFrame(() => setIsNearViewport(true));
      return () => cancelAnimationFrame(frame);
    }

    const observer = new IntersectionObserver(
      ([entry]) => {
        if (!entry?.isIntersecting) return;
        setIsNearViewport(true);
        observer.disconnect();
      },
      { root, rootMargin: "1200px 0px" },
    );
    observer.observe(element);
    return () => observer.disconnect();
  }, [rootRef, shouldRender]);

  return (
    <div
      ref={elementRef}
      className="ora-diff-file-viewport"
      style={shouldRender ? undefined : { minHeight: estimatedHeight }}
      aria-busy={!shouldRender}
    >
      {shouldRender ? (
        <MemoizedTaskDiffFile file={file} {...fileProps} />
      ) : null}
    </div>
  );
}

import type { CloudConnection, MarketplaceAutoSyncEvent } from "@ora/contracts";
import type { ReleaseNote } from "../lib/release-note";
export type { MarketplaceAutoSyncEvent } from "@ora/contracts";

export type PathSelectionKind = "file" | "directory";

export interface SelectPathOptions {
  kind: PathSelectionKind;
  initialPath?: string;
}

/** Defines one user-initiated text-file export without exposing host-specific dialogs. */
export interface SaveTextFileOptions {
  defaultFileName: string;
  content: string;
}

/** Defines one native save dialog whose chosen path the caller consumes itself. */
export interface SelectSavePathOptions {
  defaultFileName: string;
}

/** Reads and updates the Desktop worktree root used for new task worktrees. */
export interface WorktreeStorageCapability {
  getRoot(): Promise<string>;
  setRoot(path: string): Promise<void>;
}

/** The host operating system, as far as the window chrome needs to care. */
export type WindowManagerOs = "windows" | "linux";

/**
 * Whether this host wants the app to paint its own window controls.
 *
 * A frameless Windows/Linux window reports `overlay` and hands back the
 * imperative window commands the custom title bar drives. A host without a
 * native window to control (Web, tests, or an unrecognized OS) reports `none`,
 * so the shell renders no controls at all.
 */
export type WindowControlsCapability =
  | { kind: "none" }
  | {
      kind: "overlay";
      os: WindowManagerOs;
      minimize(): Promise<void>;
      toggleMaximize(): Promise<void>;
      close(): Promise<void>;
      isMaximized(): Promise<boolean>;
      /**
       * Observes maximize-state changes so the maximize/restore glyph can follow
       * the window. Returns an unsubscribe function.
       */
      subscribeMaximized(listener: (maximized: boolean) => void): () => void;
    };

/** The host application a resolved location can be handed off to. */
export type LocationTarget = "explorer" | "terminal" | "vscode";

/**
 * Hands an absolute path off to a file manager, terminal, or VS Code on the host OS.
 *
 * Desktop exposes the calls the split button drives - resolving either a
 * Workspace or task directory, then opening it in the chosen target.
 */
export interface LocationActionsCapability {
  /** Whether `open("explorer", path)` can reveal a file in the host file manager. */
  readonly canRevealInFileManager?: boolean;
  /** Resolves the absolute working directory backing one isolated worktree task. */
  resolveTaskCwd(taskId: string): Promise<string>;
  /** Resolves the absolute local directory backing one Workspace. */
  resolveWorkspaceCwd(workspaceId: string): Promise<string>;
  /** Available only on hosts with guarded native document operations. */
  documentAction?(
    path: string,
    action: "inspect" | "copyText" | "saveAs",
  ): Promise<
    | { kind: "file"; revision: string }
    | { kind: "text"; text: string }
    | {
        kind:
          | "directory"
          | "saved"
          | "cancelled"
          | "exists"
          | "unavailable"
          | "tooLarge"
          | "binary";
      }
  >;
  openDocument?(
    absolutePath: string,
    action?: "explorer" | "vscode",
  ): Promise<void>;
  /** Opens one absolute path in the chosen host application. */
  open(target: LocationTarget, path: string): Promise<void>;
}

/**
 * Explains why a release cannot be installed by the updater itself. Mirrors the Rust
 * `ManualUpdateReason` in `apps/desktop/src-tauri/src/update.rs`.
 */
export type ManualUpdateReason = "system_package" | "unpackaged_binary";

/**
 * Describes the native Desktop updater state shown by the shell's version control. Notes come from
 * the unsigned manifest; the host has bounded them, and an empty list means there are none to show.
 */
export type DesktopUpdateStatus =
  | { kind: "unchecked" }
  | { kind: "current" }
  | { kind: "checking" }
  /**
   * A newer release exists but the update server has no download slot free yet. The host checks
   * again by itself at `retryAt` (milliseconds since the Unix epoch); nothing has failed.
   */
  | { kind: "queued"; version: string; retryAt: number }
  | {
      kind: "downloading";
      version: string;
      downloaded: number;
      total: number | null;
    }
  | { kind: "ready"; version: string; notes: ReleaseNote[] }
  | {
      kind: "manual_update";
      version: string;
      reason: ManualUpdateReason;
      notes: ReleaseNote[];
    }
  | { kind: "installing"; version: string }
  | ({ kind: "failed"; message: string } & DesktopUpdateFailure);

/**
 * Names what failed, as the host saw it: a check covers fetching, downloading, and verifying a
 * release before it is offered; an installation is the confirmed release's last verification.
 */
export type DesktopUpdateFailure =
  { operation: "check" } | { operation: "install"; version: string };

export interface DesktopUpdateWork {
  kind: string;
  id: string;
  identity: string;
  name: string;
  status: string;
  workspace?: string | null;
  scheduledTaskId?: string | null;
}

export type DesktopUpdateImpact =
  { kind: "unknown" } | { kind: "known"; work: DesktopUpdateWork[] };

export interface DesktopUpdateConfirmation {
  impact: DesktopUpdateImpact;
  token: string | null;
}

/** Exposes update status and installation without coupling shared UI to Tauri IPC. */
export interface DesktopUpdateCapability {
  getStatus(): Promise<DesktopUpdateStatus>;
  getImpact(): Promise<DesktopUpdateImpact>;
  prepareConfirmation(version: string): Promise<DesktopUpdateConfirmation>;
  /**
   * Installs the confirmed version. When another release replaced it, the host rejects with the
   * `desktop_update_release_replaced` contract error; when nothing is ready any more, with
   * `desktop_update_no_pending_update`. Either way it has already published the current status.
   */
  install(version: string, confirmation: string): Promise<boolean>;
  /** Runs an update check on demand, outside the scheduled delayed and cron checks. */
  check(): Promise<void>;
  onStatus(
    listener: (status: DesktopUpdateStatus) => void,
  ): Promise<() => void>;
}

/** Byte-level progress for one marketplace package download. */
export interface PluginInstallProgress {
  pluginId: string;
  downloaded: number;
  total: number | null;
}

/** Announces Cloud connection changes the host makes on its own, such as a finished sign-in. */
export interface CloudConnectionCapability {
  onChanged(
    listener: (connection: CloudConnection) => void,
  ): Promise<() => void>;
}

/** Exposes native marketplace transfer events without coupling shared UI to Tauri. */
export interface PluginMarketplaceCapability {
  onInstallProgress(
    listener: (progress: PluginInstallProgress) => void,
  ): Promise<() => void>;
  onAutoSyncChanged(
    listener: (event: MarketplaceAutoSyncEvent) => void,
  ): Promise<() => void>;
}

/** Where a plugin surface renders: docked into the right panel or in its own native window. */
export type SurfaceTarget = "embedded" | "windowed";

/** Lifecycle of one native surface instance, mirrored from the backend registry. */
export type SurfaceState =
  "opening" | "open" | "migrating" | "closing" | "failed";

/** One live plugin surface owned by the host runtime. */
/** Which kind of surface a record hosts; decides the entry look and the download behavior. */
export type SurfaceKind = "workbench" | "webview";

/** One live plugin surface owned by the host runtime. */
export interface SurfaceRecord {
  instance: number;
  pluginId: string;
  kind: SurfaceKind;
  title: string;
  target: SurfaceTarget;
  state: SurfaceState;
}

/** Lifecycle and download notifications emitted by the host for every surface instance. */
export type SurfaceEvent =
  | {
      type: "opened";
      instance: number;
      pluginId: string;
      kind: SurfaceKind;
      target: SurfaceTarget;
      title: string;
    }
  | { type: "migrated"; instance: number; target: SurfaceTarget }
  | { type: "migrateFailed"; instance: number; reason: string }
  | { type: "failed"; instance: number; reason: string }
  | { type: "closed"; instance: number }
  | {
      type: "downloadStarted";
      instance: number;
      pluginId: string;
      downloadId: number;
      fileName: string;
    }
  | {
      /** A prompt-disposition download landed; the user must pick one of `actions`. */
      type: "downloadChoice";
      instance: number;
      pluginId: string;
      downloadId: number;
      pageOrigin: string;
      fileName: string;
      sizeBytes: number;
      actions: DownloadAction[];
    }
  | {
      type: "downloadCompleted";
      instance: number;
      pluginId: string;
      downloadId: number;
      fileName: string;
      action: string;
      /** For a completed `import_skill`: the prepared import session to open for review. */
      importSessionId: string | null;
    }
  | {
      type: "downloadFailed";
      instance: number;
      pluginId: string;
      downloadId: number;
      fileName: string;
      reason: string;
    };

/** The closed set of host download actions a webview-plugin download may resolve to. */
export type DownloadAction = "import_skill" | "save_as";

/** The result of resolving a webview-plugin download. */
export interface ResolveDownloadOutcome {
  action: string;
  importSessionId: string | null;
}

/** The placeholder rectangle in CSS pixels plus the device scale the native layer needs. */
export interface SurfaceBounds {
  x: number;
  y: number;
  width: number;
  height: number;
  scale: number;
}

/** Identifies the single surface an installed workbench or webview plugin contributes. */
export interface SurfaceOpenTarget {
  pluginId: string;
}

/** Drives native plugin surfaces (embedded child webviews or standalone windows). */
export interface SurfaceCapability {
  capabilities(): Promise<{ embedded: boolean }>;
  list(): Promise<SurfaceRecord[]>;
  open(target: SurfaceOpenTarget, mount: SurfaceTarget): Promise<SurfaceRecord>;
  close(instance: number): Promise<void>;
  setBounds(instance: number, bounds: SurfaceBounds): Promise<void>;
  setVisible(instance: number, visible: boolean): Promise<void>;
  popout(instance: number): Promise<void>;
  dock(instance: number): Promise<void>;
  reload(instance: number): Promise<void>;
  /** Runs a host action for a prompt-disposition webview download. */
  resolveDownload(
    downloadId: number,
    action: DownloadAction,
    destination?: string,
  ): Promise<ResolveDownloadOutcome>;
  /** Discards a prompt-disposition webview download the user dismissed. */
  discardDownload(downloadId: number): Promise<void>;
  onEvent(listener: (event: SurfaceEvent) => void): Promise<() => void>;
}

/** Lifecycle hooks for a host-driven diagnostic ZIP export. */
export interface DiagnosticExportOptions {
  /** Called once the user confirms a destination and the host begins packaging. */
  readonly onExportStart?: (destination: string) => void;
}

/** Lets the shell export diagnostics without learning any private path of the host. */
export interface DiagnosticLogsCapability {
  /**
   * Opens a host save flow for a ZIP of every retained Ora log and every installed plugin's logs,
   * and returns the destination path chosen by the user. A dismissed dialog resolves to `null`.
   */
  exportLogs(options?: DiagnosticExportOptions): Promise<string | null>;
  /**
   * Opens a host save flow for a ZIP of those logs plus the raw history of one session. The shell
   * names only the session; the host resolves where its history lives and returns the saved path,
   * or `null` when the dialog is dismissed.
   */
  exportSessionDiagnostics(
    sessionId: string,
    options?: DiagnosticExportOptions,
  ): Promise<string | null>;
  /**
   * Opens a host save flow for one installed plugin's own log and reports whether the user
   * completed the download (true), cancelled (false), or needs a specific recovery action. `fileStem` only seeds the suggested file name.
   */
  downloadPluginLog(
    pluginId: string,
    fileStem: string,
  ): Promise<
    boolean | "noLogs" | "readFailed" | "destinationBusy" | "saveFailed"
  >;
}

/** Describes one native OS notification the shell asks the host to show. */
export interface DesktopNotificationOptions {
  title: string;
  body: string;
}

/**
 * Shows native OS notifications without coupling shared UI to the host notification API.
 *
 * Clicking a notification only activates the host window: the desktop notification plugin
 * exposes click actions on mobile platforms only, so actionable navigation is offered by the
 * in-app surface that raises the notification.
 */
export interface DesktopNotificationsCapability {
  /** Shows one OS notification; resolves to `false` when the host cannot notify. */
  show(options: DesktopNotificationOptions): Promise<boolean>;
}

/** A system notification the host can bring back to the app when it is clicked. */
export interface NavigableNotification {
  /** The fact's key, echoed back on click. */
  key: string;
  /** The target's identity; a newer notification for the same target replaces the older one. */
  target: string;
  group: "chat" | "workflow" | "scheduled_task";
  title: string;
  body: string;
}

/** A click on a navigable notification, delivered before the host focuses the window. */
export interface NotificationActivation {
  key: string;
  target: string;
}

/**
 * System notifications whose clicks reach the app (desktop notification ADR D5).
 *
 * Windows delivers a click only while the toast is on screen and holds a callback; a click from
 * the notification centre may not reach the app at all, so callers keep their own way back.
 */
export interface NavigableNotificationsCapability {
  /** Shows one notification; resolves to `false` when the host could not show it. */
  show(notification: NavigableNotification): Promise<boolean>;
  /** Calls `listener` for each delivered click; returns the unsubscribe function. */
  onActivated(
    listener: (activation: NotificationActivation) => void,
  ): () => void;
}

/**
 * Reports whether the host's main window is the foreground window.
 *
 * Reminders choose their channel from this rather than from page visibility: a window covered
 * by another application still reports `visible`, yet the user is not looking at it.
 */
export interface WindowFocusCapability {
  isFocused(): Promise<boolean>;
  /** Calls `listener` on every focus change; returns the unsubscribe function. */
  onFocusChanged(listener: (focused: boolean) => void): () => void;
}

/** Exports one Scheduled Run artifact to a user-selected host path. */
export interface ScheduledArtifactsCapability {
  /** Copies the registered artifact to `destination`, the native save dialog's choice. */
  download(
    runId: string,
    relativePath: string,
    destination: string,
  ): Promise<void>;
}

/** Describes the local installation that a host runs from. */
export interface InstallationCapability {
  /** Whether this process created the local data, so no earlier version ran here. */
  isNew(): Promise<boolean>;
}

/** Collects the host capabilities consumed by the shared application shell. */
export interface PlatformAdapter {
  readonly worktreeStorage: WorktreeStorageCapability;
  readonly windowControls: WindowControlsCapability;
  readonly locationActions: LocationActionsCapability;
  readonly surfaces: SurfaceCapability;
  readonly updates?: DesktopUpdateCapability;
  readonly installation?: InstallationCapability;
  readonly pluginMarketplace?: PluginMarketplaceCapability;
  readonly cloudConnection?: CloudConnectionCapability;
  readonly diagnosticLogs?: DiagnosticLogsCapability;
  readonly scheduledArtifacts?: ScheduledArtifactsCapability;
  readonly desktopNotifications?: DesktopNotificationsCapability;
  readonly navigableNotifications?: NavigableNotificationsCapability;
  readonly windowFocus?: WindowFocusCapability;
  selectPath(options: SelectPathOptions): Promise<string | null>;
  /** Opens the native save dialog and returns the chosen path, or null when dismissed. */
  selectSavePath(options: SelectSavePathOptions): Promise<string | null>;
  saveTextFile(options: SaveTextFileOptions): Promise<boolean>;
  /**
   * Opens an http(s) or mailto URL in the host browser. Prompt-box links call
   * this so Desktop is not stuck with a webview `window.open` that never leaves
   * the app.
   */
  openExternalUrl(url: string): Promise<void>;
  /** Screen hit-testing happens before the composer redeems these one-use grants. */
  subscribeChatDrop?(
    listener: (drop: NativeChatDrop) => void,
    onHover?: (point: { x: number; y: number } | null) => void,
  ): () => void;
  /**
   * Host OS file drops (Explorer → WebView2) never fill HTML5 `dataTransfer.files`.
   * Desktop listens to the native drag-drop event and reports dropped paths.
   */
  subscribeOsFileDrop?(
    listener: (paths: readonly string[]) => void,
  ): () => void;
  /** Reads a user-dropped file so the import picker can preview it as a `File`. */
  readOsTextFile?(path: string): Promise<OsDroppedTextFile>;
}

/** An OS drop grants access only to the indexed items, once per item. */
export interface NativeChatDrop {
  x: number;
  y: number;
  names: string[];
  overflow: boolean;
  read: (
    index: number,
    referenceOnly?: boolean,
  ) => Promise<ArrayBuffer | { path: string; kind: "file" | "directory" }>;
}

/** Contents of a file the user dropped onto the desktop window. */
export interface OsDroppedTextFile {
  name: string;
  size: number;
  content: string;
}

/** Reports a caller bug that attempts to open two selectors on one adapter concurrently. */
export class PathSelectionInProgressError extends Error {
  constructor() {
    super("a path selection request is already in progress");
    this.name = "PathSelectionInProgressError";
  }
}

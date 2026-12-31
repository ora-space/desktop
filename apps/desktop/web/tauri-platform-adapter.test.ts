import { cloudConnectionWire } from "./cloud-connection-fixtures.generated";
import { marketplaceAutoSyncWire } from "./marketplace-sync-fixtures.generated";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PathSelectionInProgressError } from "@ora/app-shell/platform";
import { RemoteContractError } from "@ora/contracts";
import { createTauriPlatformAdapter } from "./tauri-platform-adapter";

const { onDragDropEventMock, isFocusedMock, onFocusChangedMock } = vi.hoisted(
  () => ({
    onDragDropEventMock: vi.fn(),
    isFocusedMock: vi.fn(),
    onFocusChangedMock: vi.fn(),
  }),
);

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(), save: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({ onDragDropEvent: onDragDropEventMock }),
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isFocused: isFocusedMock,
    onDragDropEvent: onDragDropEventMock,
    onFocusChanged: onFocusChangedMock,
  }),
}));

const openMock = vi.mocked(open);
const saveMock = vi.mocked(save);
const invokeMock = vi.mocked(invoke);
const listenMock = vi.mocked(listen);

describe("TauriPlatformAdapter", () => {
  afterEach(() => vi.useRealTimers());

  beforeEach(() => {
    openMock.mockReset();
    saveMock.mockReset();
    invokeMock.mockReset();
    listenMock.mockReset();
    onDragDropEventMock.mockReset();
    isFocusedMock.mockReset();
    onFocusChangedMock.mockReset();
  });

  it("reports the main window's focus and stops forwarding after unsubscribe", async () => {
    const stop = vi.fn();
    isFocusedMock.mockResolvedValue(false);
    onFocusChangedMock.mockResolvedValue(stop);
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    const { windowFocus } = createTauriPlatformAdapter();
    const listener = vi.fn();

    const focused = await windowFocus?.isFocused();
    const unsubscribe = windowFocus?.onFocusChanged(listener);
    const handler = onFocusChangedMock.mock.calls[0]?.[0] as (event: {
      payload: boolean;
    }) => void;
    handler({ payload: true });
    unsubscribe?.();
    handler({ payload: false });
    await Promise.resolve();

    expect([focused, listener.mock.calls, stop.mock.calls.length]).toEqual([
      false,
      [[true]],
      1,
    ]);
    vi.unstubAllGlobals();
  });

  it("offers no window focus or navigable notifications without the Tauri bridge", () => {
    const adapter = createTauriPlatformAdapter();
    expect([adapter.windowFocus, adapter.navigableNotifications]).toEqual([
      undefined,
      undefined,
    ]);
  });

  it("shows a navigable notification through the host and forwards its clicks until unsubscribed", async () => {
    const stop = vi.fn();
    invokeMock.mockResolvedValueOnce({ shown: true });
    listenMock.mockResolvedValue(stop);
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    const { navigableNotifications } = createTauriPlatformAdapter();
    const notification = {
      key: "node:n1:turn3",
      target: "node:run-1:review",
      group: "workflow" as const,
      title: "Nightly release",
      body: "Node is waiting for you",
    };
    const listener = vi.fn();

    const shown = await navigableNotifications?.show(notification);
    const unsubscribe = navigableNotifications?.onActivated(listener);
    const handler = listenMock.mock.calls[0]?.[1] as (event: {
      payload: { key: string; target: string };
    }) => void;
    handler({
      payload: { key: notification.key, target: notification.target },
    });
    unsubscribe?.();
    handler({ payload: { key: "later", target: "node:run-1:other" } });
    await Promise.resolve();

    expect([
      shown,
      invokeMock.mock.calls,
      listenMock.mock.calls[0]?.[0],
      listener.mock.calls,
      stop.mock.calls.length,
    ]).toEqual([
      true,
      [["show_desktop_toast", { request: notification }]],
      "ora-desktop-toast-activated",
      [[{ key: notification.key, target: notification.target }]],
      1,
    ]);
    vi.unstubAllGlobals();
  });

  it("asks the host whether this installation is new", async () => {
    invokeMock.mockResolvedValueOnce(true);
    const { installation } = createTauriPlatformAdapter();

    await expect(installation?.isNew()).resolves.toBe(true);
    expect(invokeMock).toHaveBeenCalledExactlyOnceWith("is_new_installation");
  });

  it("installs the confirmed version only", async () => {
    invokeMock.mockResolvedValueOnce(undefined);
    const { updates } = createTauriPlatformAdapter();

    await updates?.install("0.8.0", "token");
    expect(invokeMock).toHaveBeenCalledExactlyOnceWith(
      "install_desktop_update",
      { version: "0.8.0", confirmation: "token" },
    );
  });

  it("rejects an installation with the decoded contract error", async () => {
    invokeMock.mockRejectedValueOnce({
      code: "desktop_update_release_replaced",
      params: {},
      requestId: "00000000-0000-4000-8000-000000000001",
    });
    const { updates } = createTauriPlatformAdapter();

    const rejection = await updates
      ?.install("0.8.0", "token")
      .catch((error) => error);
    expect(rejection).toBeInstanceOf(RemoteContractError);
    expect((rejection as RemoteContractError).code).toBe(
      "desktop_update_release_replaced",
    );
  });

  it("maps surface commands to the desktop command names and request shapes", async () => {
    const record = {
      instance: 7,
      pluginId: "ora.skill-hub",
      kind: "webview",
      title: "Example Hub",
      target: "embedded",
      state: "opening",
    };
    invokeMock.mockResolvedValueOnce({ embedded: true });
    invokeMock.mockResolvedValueOnce([record]);
    invokeMock.mockResolvedValueOnce(record);
    const adapter = createTauriPlatformAdapter();
    const surfaces = adapter.surfaces;

    await expect(surfaces.capabilities()).resolves.toEqual({ embedded: true });
    await expect(surfaces.list()).resolves.toEqual([record]);
    await expect(
      surfaces.open({ pluginId: "ora.skill-hub" }, "embedded"),
    ).resolves.toEqual(record);
    await surfaces.setBounds(7, { x: 1, y: 2, width: 3, height: 4, scale: 2 });
    await surfaces.setVisible(7, false);
    await surfaces.popout(7);
    await surfaces.dock(7);
    await surfaces.reload(7);
    await surfaces.close(7);

    expect(invokeMock.mock.calls).toEqual([
      ["surface_capabilities"],
      ["surface_list"],
      [
        "surface_open",
        {
          request: {
            pluginId: "ora.skill-hub",
            target: "embedded",
          },
        },
      ],
      [
        "surface_set_bounds",
        { request: { instance: 7, x: 1, y: 2, width: 3, height: 4, scale: 2 } },
      ],
      ["surface_set_visible", { request: { instance: 7, visible: false } }],
      ["surface_popout", { request: { instance: 7 } }],
      ["surface_dock", { request: { instance: 7 } }],
      ["surface_reload", { request: { instance: 7 } }],
      ["surface_close", { request: { instance: 7 } }],
    ]);
  });

  it("forwards surface lifecycle events and stops listening on unsubscribe", async () => {
    const stop = vi.fn();
    const listener = vi.fn();
    let forward: ((event: { payload: unknown }) => void) | undefined;
    listenMock.mockImplementation(async (_event, handler) => {
      forward = handler as (event: { payload: unknown }) => void;
      return stop;
    });
    const adapter = createTauriPlatformAdapter();

    const unsubscribe = await adapter.surfaces.onEvent(listener);
    forward?.({
      payload: {
        type: "downloadCompleted",
        instance: 7,
        pluginId: "ora.skill-hub",
        fileName: "skill.zip",
        path: "/downloads/skill.zip",
      },
    });
    unsubscribe();

    expect(listenMock).toHaveBeenCalledWith(
      "surface://event",
      expect.any(Function),
    );
    expect(listener).toHaveBeenCalledWith({
      type: "downloadCompleted",
      instance: 7,
      pluginId: "ora.skill-hub",
      fileName: "skill.zip",
      path: "/downloads/skill.zip",
    });
    expect(stop).toHaveBeenCalledOnce();
  });

  it("forwards marketplace install progress and stops listening on unsubscribe", async () => {
    const stop = vi.fn();
    const listener = vi.fn();
    let forward: ((event: { payload: unknown }) => void) | undefined;
    listenMock.mockImplementation(async (_event, handler) => {
      forward = handler as (event: { payload: unknown }) => void;
      return stop;
    });
    const adapter = createTauriPlatformAdapter();

    const unsubscribe =
      await adapter.pluginMarketplace.onInstallProgress(listener);
    forward?.({
      payload: {
        pluginId: "official/weather",
        downloaded: 4,
        total: 10,
      },
    });
    unsubscribe();

    expect(listenMock).toHaveBeenCalledWith(
      "plugin-install-progress",
      expect.any(Function),
    );
    expect(listener).toHaveBeenCalledWith({
      pluginId: "official/weather",
      downloaded: 4,
      total: 10,
    });
    expect(stop).toHaveBeenCalledOnce();
  });

  it("consumes Rust-serialized auto-sync events and releases the native listener", async () => {
    const stop = vi.fn();
    const listener = vi.fn();
    let forward: ((event: { payload: unknown }) => void) | undefined;
    listenMock.mockImplementation(async (_event, handler) => {
      forward = handler as (event: { payload: unknown }) => void;
      return stop;
    });
    const adapter = createTauriPlatformAdapter();
    const unsubscribe =
      await adapter.pluginMarketplace.onAutoSyncChanged(listener);
    for (const payload of marketplaceAutoSyncWire.payloads)
      forward?.({ payload });
    unsubscribe();

    expect(listenMock).toHaveBeenCalledWith(
      marketplaceAutoSyncWire.route,
      expect.any(Function),
    );
    expect(listener.mock.calls).toEqual([
      [{ kind: "started" }],
      [{ kind: "finished" }],
    ]);
    expect(stop).toHaveBeenCalledOnce();
  });

  it("consumes Rust-serialized Cloud connection changes and releases the native listener", async () => {
    const stop = vi.fn();
    const listener = vi.fn();
    let forward: ((event: { payload: unknown }) => void) | undefined;
    listenMock.mockImplementation(async (_event, handler) => {
      forward = handler as (event: { payload: unknown }) => void;
      return stop;
    });
    const adapter = createTauriPlatformAdapter();
    const unsubscribe = await adapter.cloudConnection.onChanged(listener);
    for (const payload of cloudConnectionWire.payloads) forward?.({ payload });
    unsubscribe();

    expect(listenMock).toHaveBeenCalledWith(
      cloudConnectionWire.route,
      expect.any(Function),
    );
    expect(listener.mock.calls).toEqual(
      cloudConnectionWire.payloads.map((payload) => [payload]),
    );
    expect(stop).toHaveBeenCalledOnce();
  });

  it("reads and updates the desktop worktree root through Tauri commands", async () => {
    invokeMock.mockResolvedValueOnce({ worktreeRoot: "/home/ora/worktrees" });
    const adapter = createTauriPlatformAdapter();

    await expect(adapter.worktreeStorage.getRoot()).resolves.toBe(
      "/home/ora/worktrees",
    );
    await adapter.worktreeStorage.setRoot("/mnt/worktrees");

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_worktree_root", {
      request: {},
    });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "set_worktree_root", {
      request: { worktreeRoot: "/mnt/worktrees" },
    });
  });

  it("maps directory selection and its initial path to the native dialog", async () => {
    openMock.mockResolvedValue("/home/ora/project");
    const adapter = createTauriPlatformAdapter();

    await expect(
      adapter.selectPath({ kind: "directory", initialPath: "/home/ora" }),
    ).resolves.toBe("/home/ora/project");
    expect(openMock).toHaveBeenCalledWith({
      directory: true,
      multiple: false,
      defaultPath: "/home/ora",
    });
  });

  it("saves exported workflow JSON at the native dialog destination", async () => {
    saveMock.mockResolvedValue("/home/ora/export.reactflow.json");
    const adapter = createTauriPlatformAdapter();

    await expect(
      adapter.saveTextFile({
        defaultFileName: "workflow.reactflow.json",
        content: '{"id":"workflow"}\n',
      }),
    ).resolves.toBe(true);

    expect(saveMock).toHaveBeenCalledWith({
      defaultPath: "workflow.reactflow.json",
      filters: [{ name: "JSON", extensions: ["json"] }],
    });
    expect(invokeMock).toHaveBeenCalledWith("write_workflow_export", {
      request: {
        path: "/home/ora/export.reactflow.json",
        content: '{"id":"workflow"}\n',
      },
    });
  });

  it.each([
    ["Windows", 1.5, { x: 200, y: 80 }],
    ["Linux", 2, { x: 300, y: 120 }],
  ] as const)(
    "maps %s hover and drops to logical coordinates and only reads on demand",
    async (userAgent, devicePixelRatio, expected) => {
      vi.stubGlobal("navigator", { userAgent });
      vi.stubGlobal("window", { __TAURI_INTERNALS__: {}, devicePixelRatio });
      const stop = vi.fn();
      const stopHover = vi.fn();
      listenMock.mockResolvedValue(stop);
      onDragDropEventMock.mockResolvedValue(stopHover);
      const listener = vi.fn();
      const hover = vi.fn();
      const dispose = createTauriPlatformAdapter().subscribeChatDrop(
        listener,
        hover,
      );
      const move = onDragDropEventMock.mock.calls[0][0];
      const drop = listenMock.mock.calls.find(
        ([event]) => event === "chat-file-drop",
      )![1];
      const position = { x: 300, y: 120 };
      move({ payload: { type: "over", position } });
      move({ payload: { type: "leave" } });
      const event = {
        event: "chat-file-drop",
        id: 1,
        payload: { ...position, id: 7, names: ["a.txt"], overflow: false },
      };
      drop(event);
      expect(hover.mock.calls).toEqual([[expected], [null]]);
      expect(listener.mock.calls[0][0]).toMatchObject({
        ...expected,
        names: ["a.txt"],
      });
      expect(invokeMock).not.toHaveBeenCalled();
      await listener.mock.calls[0][0].read(0);
      expect(invokeMock).toHaveBeenCalledWith("read_chat_drop", {
        id: 7,
        index: 0,
        referenceOnly: false,
      });
      await listener.mock.calls[0][0].read(1, true);
      expect(invokeMock).toHaveBeenLastCalledWith("read_chat_drop", {
        id: 7,
        index: 1,
        referenceOnly: true,
      });
      dispose();
      move({ payload: { type: "over", position } });
      drop(event);
      await Promise.resolve();
      expect(listener).toHaveBeenCalledOnce();
      expect(hover).toHaveBeenCalledTimes(2);
      expect(stop).toHaveBeenCalledOnce();
      expect(stopHover).toHaveBeenCalledOnce();
      vi.unstubAllGlobals();
    },
  );

  it("forwards native OS file drops and reads the dropped path", async () => {
    const stop = vi.fn();
    onDragDropEventMock.mockResolvedValue(stop);
    invokeMock.mockResolvedValue({
      name: "import.reactflow.json",
      size: 12,
      content: '{"ok":true}',
    });
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    const adapter = createTauriPlatformAdapter();
    const listener = vi.fn();
    const unsubscribe = adapter.subscribeOsFileDrop(listener);

    expect(onDragDropEventMock).toHaveBeenCalledOnce();
    const handler = onDragDropEventMock.mock.calls[0]?.[0] as (event: {
      payload: { type: string; paths?: string[] };
    }) => void;
    handler({ payload: { type: "over" } });
    handler({
      payload: { type: "drop", paths: ["/tmp/import.reactflow.json"] },
    });
    expect(listener).toHaveBeenCalledWith(["/tmp/import.reactflow.json"]);

    await expect(
      adapter.readOsTextFile("/tmp/import.reactflow.json"),
    ).resolves.toEqual({
      name: "import.reactflow.json",
      size: 12,
      content: '{"ok":true}',
    });
    expect(invokeMock).toHaveBeenCalledWith("read_workflow_import", {
      request: { path: "/tmp/import.reactflow.json" },
    });

    unsubscribe();
    await Promise.resolve();
    expect(stop).toHaveBeenCalledOnce();
    vi.unstubAllGlobals();
  });

  it("exports all logs as a ZIP to the native save destination", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2026, 8, 3, 12, 5, 9));
    saveMock.mockResolvedValue("/home/ora/ora-logs.zip");
    const onExportStart = vi.fn();
    const adapter = createTauriPlatformAdapter();

    await expect(
      adapter.diagnosticLogs.exportLogs({ onExportStart }),
    ).resolves.toBe("/home/ora/ora-logs.zip");

    expect(onExportStart).toHaveBeenCalledExactlyOnceWith(
      "/home/ora/ora-logs.zip",
    );
    expect(saveMock).toHaveBeenCalledWith({
      defaultPath: "ora-logs-20260903-120509.zip",
      filters: [{ name: "ZIP", extensions: ["zip"] }],
    });
    expect(invokeMock).toHaveBeenCalledWith("export_logs", {
      request: { destination: "/home/ora/ora-logs.zip" },
    });
  });

  it("exports a session diagnostic package naming only the session to the host", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2026, 8, 3, 12, 5, 9));
    saveMock.mockResolvedValue("/home/ora/diagnostics.zip");
    const adapter = createTauriPlatformAdapter();

    await expect(
      adapter.diagnosticLogs.exportSessionDiagnostics(
        "0f3a9c1e-1111-4222-8333-444455556666",
      ),
    ).resolves.toBe("/home/ora/diagnostics.zip");

    expect(saveMock).toHaveBeenCalledWith({
      defaultPath: "ora-diagnostics-0f3a9c1e-20260903-120509.zip",
      filters: [{ name: "ZIP", extensions: ["zip"] }],
    });
    expect(invokeMock).toHaveBeenCalledWith("export_session_diagnostics", {
      request: {
        sessionId: "0f3a9c1e-1111-4222-8333-444455556666",
        destination: "/home/ora/diagnostics.zip",
      },
    });
  });

  it("normalizes contract errors rejected by diagnostic export commands", async () => {
    saveMock.mockResolvedValue("/home/ora/data/ora-logs.zip");
    invokeMock.mockRejectedValueOnce({
      code: "diagnostic_export_destination_protected",
      params: {},
      requestId: "00000000-0000-4000-8000-000000000001",
    });
    invokeMock.mockRejectedValueOnce({
      code: "diagnostic_export_session_unavailable",
      params: {},
      requestId: "00000000-0000-4000-8000-000000000002",
    });
    const adapter = createTauriPlatformAdapter();

    const logsError = await adapter.diagnosticLogs
      .exportLogs()
      .catch((error: unknown) => error);
    expect(logsError).toBeInstanceOf(RemoteContractError);
    expect((logsError as RemoteContractError).code).toBe(
      "diagnostic_export_destination_protected",
    );
    expect((logsError as RemoteContractError).requestId).toBe(
      "00000000-0000-4000-8000-000000000001",
    );

    const sessionError = await adapter.diagnosticLogs
      .exportSessionDiagnostics("session-1")
      .catch((error: unknown) => error);
    expect(sessionError).toBeInstanceOf(RemoteContractError);
    expect((sessionError as RemoteContractError).code).toBe(
      "diagnostic_export_session_unavailable",
    );
    expect((sessionError as RemoteContractError).requestId).toBe(
      "00000000-0000-4000-8000-000000000002",
    );
  });

  it("advertises reveal-in-folder support based on host OS capability", () => {
    vi.stubGlobal("navigator", {
      userAgent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15",
    });
    expect(
      createTauriPlatformAdapter().locationActions.canRevealInFileManager,
    ).toBe(false);

    vi.stubGlobal("navigator", {
      userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
    });
    expect(
      createTauriPlatformAdapter().locationActions.canRevealInFileManager,
    ).toBe(true);
    vi.unstubAllGlobals();
  });

  it("keeps guarded Windows chat targets distinct from workspace navigation", async () => {
    vi.stubGlobal("navigator", { userAgent: "Windows NT 10.0" });
    try {
      const host = createTauriPlatformAdapter().locationActions;
      const path = "C:/repo/docs/file.pdf";
      for (const action of ["explorer", "vscode"] as const) {
        await host.openDocument?.(path, action);
        await host.open(action, path);
      }
      expect(invokeMock.mock.calls).toEqual(
        ["documentexplorer", "explorer", "documentvscode", "vscode"].map(
          (target) => ["open_location", { request: { target, path } }],
        ),
      );
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("downloads one plugin's log under a sanitized suggested name", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2026, 8, 3, 12));
    saveMock.mockResolvedValue("/home/ora/ora-plugin-claude-2026-09-03.log");
    const adapter = createTauriPlatformAdapter();

    await expect(
      adapter.diagnosticLogs.downloadPluginLog(
        "official/claude",
        "Claude Code",
      ),
    ).resolves.toBe(true);

    expect(saveMock).toHaveBeenCalledWith({
      defaultPath: "ora-plugin-Claude-Code-2026-09-03.log",
      filters: [{ name: "Log", extensions: ["log"] }],
    });
    expect(invokeMock).toHaveBeenCalledWith("download_plugin_log", {
      request: {
        pluginId: "official/claude",
        destination: "/home/ora/ora-plugin-claude-2026-09-03.log",
      },
    });
  });

  it("skips the plugin command on cancellation and allows another dialog", async () => {
    const logs = createTauriPlatformAdapter().diagnosticLogs;
    saveMock
      .mockResolvedValueOnce(null)
      .mockResolvedValueOnce("/tmp/plugin.log");
    await expect(logs.downloadPluginLog("test.one", "One")).resolves.toBe(
      false,
    );
    expect(invokeMock).not.toHaveBeenCalled();
    await expect(logs.downloadPluginLog("test.two", "Two")).resolves.toBe(true);
    expect(invokeMock).toHaveBeenCalledWith("download_plugin_log", {
      request: { pluginId: "test.two", destination: "/tmp/plugin.log" },
    });
  });

  it.each(["noLogs", "readFailed", "destinationBusy", "saveFailed"])(
    "preserves the plugin log outcome %s",
    async (reason) => {
      saveMock.mockResolvedValue("/tmp/plugin.log");
      invokeMock.mockRejectedValueOnce(reason);
      await expect(
        createTauriPlatformAdapter().diagnosticLogs.downloadPluginLog(
          "test.one",
          "One",
        ),
      ).resolves.toBe(reason);
    },
  );

  it("does not invoke the host when diagnostic log saving is cancelled", async () => {
    saveMock.mockResolvedValue(null);
    const onExportStart = vi.fn();
    const adapter = createTauriPlatformAdapter();

    await expect(
      adapter.diagnosticLogs.exportLogs({ onExportStart }),
    ).resolves.toBeNull();

    expect(onExportStart).not.toHaveBeenCalled();
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("opens http URLs through the native host command", async () => {
    invokeMock.mockResolvedValueOnce(undefined);
    const adapter = createTauriPlatformAdapter();

    await adapter.openExternalUrl("https://example.com");

    expect(invokeMock).toHaveBeenCalledWith("open_external_url", {
      request: { url: "https://example.com" },
    });
  });

  it("returns null on cancellation and rejects concurrent native dialogs", async () => {
    const resolvers: Array<(path: string | null) => void> = [];
    const pendingOpen = new Promise<string | null>((resolve) => {
      resolvers.push(resolve);
    });
    openMock.mockReturnValue(pendingOpen);
    const adapter = createTauriPlatformAdapter();
    const firstSelection = adapter.selectPath({ kind: "file" });

    await expect(adapter.selectPath({ kind: "file" })).rejects.toBeInstanceOf(
      PathSelectionInProgressError,
    );
    resolvers[0]!(null);
    await expect(firstSelection).resolves.toBeNull();
  });

  it("releases the native dialog lock after the save dialog closes while diagnostic export runs", async () => {
    let resolveSaveDialog: ((path: string | null) => void) | undefined;
    let resolveExport: (() => void) | undefined;
    saveMock.mockImplementationOnce(
      () =>
        new Promise<string | null>((resolve) => {
          resolveSaveDialog = resolve;
        }),
    );
    invokeMock.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          resolveExport = resolve;
        }),
    );
    const adapter = createTauriPlatformAdapter();

    const exportPromise = adapter.diagnosticLogs.exportLogs();

    // While the native save dialog is open, other native dialogs are still rejected.
    await expect(
      adapter.selectPath({ kind: "directory" }),
    ).rejects.toBeInstanceOf(PathSelectionInProgressError);
    await expect(
      adapter.selectSavePath({ defaultFileName: "other.json" }),
    ).rejects.toBeInstanceOf(PathSelectionInProgressError);

    // Once the user picks a destination and the dialog closes, the lock is released even while
    // the host is still packaging the ZIP in the background.
    resolveSaveDialog!("/home/ora/ora-logs.zip");
    await vi.waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("export_logs", {
        request: { destination: "/home/ora/ora-logs.zip" },
      }),
    );

    openMock.mockResolvedValueOnce("/home/ora/worktrees");
    await expect(adapter.selectPath({ kind: "directory" })).resolves.toBe(
      "/home/ora/worktrees",
    );

    saveMock.mockResolvedValueOnce("/home/ora/other.json");
    await expect(
      adapter.selectSavePath({ defaultFileName: "other.json" }),
    ).resolves.toBe("/home/ora/other.json");

    resolveExport!();
    await expect(exportPromise).resolves.toBe("/home/ora/ora-logs.zip");
  });

  it("releases the native dialog lock after the save dialog closes while saveTextFile writes", async () => {
    let resolveSaveDialog: ((path: string | null) => void) | undefined;
    let resolveWrite: (() => void) | undefined;
    saveMock.mockImplementationOnce(
      () =>
        new Promise<string | null>((resolve) => {
          resolveSaveDialog = resolve;
        }),
    );
    invokeMock.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          resolveWrite = resolve;
        }),
    );
    const adapter = createTauriPlatformAdapter();

    const savePromise = adapter.saveTextFile({
      defaultFileName: "workflow.reactflow.json",
      content: '{"id":"workflow"}\n',
    });

    await expect(adapter.selectPath({ kind: "file" })).rejects.toBeInstanceOf(
      PathSelectionInProgressError,
    );

    resolveSaveDialog!("/home/ora/workflow.reactflow.json");
    await vi.waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("write_workflow_export", {
        request: {
          path: "/home/ora/workflow.reactflow.json",
          content: '{"id":"workflow"}\n',
        },
      }),
    );

    openMock.mockResolvedValueOnce("/home/ora/import.json");
    await expect(adapter.selectPath({ kind: "file" })).resolves.toBe(
      "/home/ora/import.json",
    );

    resolveWrite!();
    await expect(savePromise).resolves.toBe(true);
  });
});

import { RemoteContractError } from "@ora/contracts";
import { toast } from "@ora/ui";
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { appI18n } from "../../i18n/i18n-instance";
import {
  PlatformProvider,
  type DiagnosticExportOptions,
  type LocationActionsCapability,
  type PlatformAdapter,
} from "../../platform";
import { createStubPlatform } from "../../test/stub-platform";
import {
  DIAGNOSTIC_EXPORT_LOADING_DELAY_MS,
  useDiagnosticExport,
} from "./use-diagnostic-export";

function renderExportHook(platform: PlatformAdapter) {
  return renderHook(() => useDiagnosticExport(), {
    wrapper: ({ children }) => (
      <PlatformProvider adapter={platform}>{children}</PlatformProvider>
    ),
  });
}

function createLocationActionsStub(
  canRevealInFileManager = true,
): LocationActionsCapability {
  return {
    canRevealInFileManager,
    resolveTaskCwd: vi.fn(async () => "/tmp"),
    resolveWorkspaceCwd: vi.fn(async () => "/tmp"),
    open: vi.fn(async () => undefined),
  };
}

describe("useDiagnosticExport", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("zh-CN");
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("distinguishes log package vs session diagnostic package success toasts and reveals the saved file", async () => {
    const successToast = vi
      .spyOn(toast, "success")
      .mockImplementation(() => "id");
    const locationActions = createLocationActionsStub();
    const platform: PlatformAdapter = {
      ...createStubPlatform(),
      locationActions,
      diagnosticLogs: {
        exportLogs: async () => "C:\\Users\\ora\\ora-logs.zip",
        exportSessionDiagnostics: async () =>
          "C:\\Users\\ora\\ora-diagnostics.zip",
        downloadPluginLog: async () => false,
      },
    };

    const { result } = renderExportHook(platform);

    await act(async () => {
      await result.current?.exportLogs();
    });

    expect(successToast).toHaveBeenLastCalledWith(
      "日志包已导出。",
      expect.objectContaining({
        description: "C:\\Users\\ora\\ora-logs.zip",
        action: expect.objectContaining({ label: "在文件夹中显示" }),
      }),
    );

    const logAction = successToast.mock.calls.at(-1)?.[1]?.action as
      { onClick: () => void } | undefined;
    logAction?.onClick();
    expect(locationActions.open).toHaveBeenCalledExactlyOnceWith(
      "explorer",
      "C:\\Users\\ora\\ora-logs.zip",
    );

    await act(async () => {
      await result.current?.exportSession("session-1");
    });

    expect(successToast).toHaveBeenLastCalledWith(
      "诊断包已导出。",
      expect.objectContaining({
        description: "C:\\Users\\ora\\ora-diagnostics.zip",
        action: expect.objectContaining({ label: "在文件夹中显示" }),
      }),
    );
  });

  it("reports a localized error when revealing the exported file fails", async () => {
    const successToast = vi
      .spyOn(toast, "success")
      .mockImplementation(() => "id");
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    const locationActions = createLocationActionsStub();
    vi.mocked(locationActions.open).mockRejectedValueOnce(
      new Error("unsupported"),
    );

    const { result } = renderExportHook({
      ...createStubPlatform(),
      locationActions,
      diagnosticLogs: {
        exportLogs: async () => "/tmp/ora-logs.zip",
        exportSessionDiagnostics: async () => null,
        downloadPluginLog: async () => false,
      },
    });

    await act(async () => {
      await result.current?.exportLogs();
    });

    const action = successToast.mock.calls.at(-1)?.[1]?.action as
      { onClick: () => void } | undefined;
    await act(async () => {
      action?.onClick();
      await Promise.resolve();
    });

    expect(errorToast).toHaveBeenCalledWith(
      "无法在文件夹中显示该文件，请按导出路径手动打开。",
      {
        description: "/tmp/ora-logs.zip",
      },
    );
  });

  it("surfaces localized actionable contract errors for recoverable export failures", async () => {
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    const cases = [
      {
        code: "diagnostic_export_destination_protected" as const,
        expected: "无法保存到 Ora 内部目录，请换一个保存位置重试。",
      },
      {
        code: "diagnostic_export_destination_busy" as const,
        expected: "另一个导出任务正在写入该文件，请等待其完成或更换保存位置。",
      },
      {
        code: "diagnostic_export_in_progress" as const,
        expected: "已有诊断导出正在进行，请等待当前导出完成。",
      },
      {
        code: "diagnostic_export_destination_unavailable" as const,
        expected: "所选保存位置不可用，请检查目标文件夹后重试。",
      },
      {
        code: "diagnostic_export_permission_denied" as const,
        expected: "没有该目录的写入权限，请更换保存位置或检查权限。",
      },
      {
        code: "diagnostic_export_storage_full" as const,
        expected: "磁盘空间不足，请清理空间或换到其他磁盘后重试。",
      },
      {
        code: "diagnostic_export_session_unavailable" as const,
        expected: "当前会话不可导出，可能已被删除或无效。",
      },
      {
        code: "internal_error" as const,
        expected: "内部错误。请提供请求编号 req-42 以便排查。",
      },
    ];

    for (const testCase of cases) {
      errorToast.mockClear();
      const { result, unmount } = renderExportHook({
        ...createStubPlatform(),
        diagnosticLogs: {
          exportLogs: async () => {
            throw new RemoteContractError(
              {
                code: testCase.code,
                requestId: "req-42",
                params: {},
              },
              {},
            );
          },
          exportSessionDiagnostics: async () => null,
          downloadPluginLog: async () => false,
        },
      });

      await act(async () => {
        await result.current?.exportLogs();
      });

      expect(errorToast).toHaveBeenCalledWith(testCase.expected, {
        id: undefined,
      });
      unmount();
    }
  });

  it("shows a delayed loading toast only for slow exports and replaces it on completion", async () => {
    vi.useFakeTimers();
    const loadingToast = vi
      .spyOn(toast, "loading")
      .mockImplementation(() => "id");
    const successToast = vi
      .spyOn(toast, "success")
      .mockImplementation(() => "id");
    let finishExport: ((savedPath: string | null) => void) | undefined;

    const { result } = renderExportHook({
      ...createStubPlatform(),
      diagnosticLogs: {
        exportLogs: (options?: DiagnosticExportOptions) =>
          new Promise<string | null>((resolve) => {
            options?.onExportStart?.("/tmp/big-logs.zip");
            finishExport = resolve;
          }),
        exportSessionDiagnostics: async () => null,
        downloadPluginLog: async () => false,
      },
    });

    let pending: Promise<void> | undefined;
    act(() => {
      pending = result.current?.exportLogs();
    });

    act(() => {
      vi.advanceTimersByTime(DIAGNOSTIC_EXPORT_LOADING_DELAY_MS - 1);
    });
    expect(loadingToast).not.toHaveBeenCalled();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(loadingToast).toHaveBeenCalledOnce();
    const loadingToastId = loadingToast.mock.calls[0]?.[1]?.id;
    expect(loadingToastId).toBeDefined();

    await act(async () => {
      finishExport?.("/tmp/big-logs.zip");
      await pending;
    });

    expect(successToast).toHaveBeenCalledWith(
      "日志包已导出。",
      expect.objectContaining({
        id: loadingToastId,
        description: "/tmp/big-logs.zip",
      }),
    );
  });

  it("never shows a loading toast while the save dialog is open or dismissed", async () => {
    vi.useFakeTimers();
    const loadingToast = vi
      .spyOn(toast, "loading")
      .mockImplementation(() => "id");
    const successToast = vi
      .spyOn(toast, "success")
      .mockImplementation(() => "id");
    let finishDialog: ((savedPath: string | null) => void) | undefined;

    const { result } = renderExportHook({
      ...createStubPlatform(),
      diagnosticLogs: {
        exportLogs: () =>
          new Promise<string | null>((resolve) => {
            // Save dialog is still open, so `onExportStart` has not been invoked.
            finishDialog = resolve;
          }),
        exportSessionDiagnostics: async () => null,
        downloadPluginLog: async () => false,
      },
    });

    let pending: Promise<void> | undefined;
    act(() => {
      pending = result.current?.exportLogs();
    });

    act(() => {
      vi.advanceTimersByTime(DIAGNOSTIC_EXPORT_LOADING_DELAY_MS * 3);
    });
    expect(loadingToast).not.toHaveBeenCalled();

    await act(async () => {
      finishDialog?.(null);
      await pending;
    });

    expect(loadingToast).not.toHaveBeenCalled();
    expect(successToast).not.toHaveBeenCalled();
  });

  it("omits the show-in-folder action while still displaying the saved path when host reveal is unsupported", async () => {
    const successToast = vi
      .spyOn(toast, "success")
      .mockImplementation(() => "id");
    const { result } = renderExportHook({
      ...createStubPlatform(),
      locationActions: createLocationActionsStub(false),
      diagnosticLogs: {
        exportLogs: async () => "/home/ora/ora-logs.zip",
        exportSessionDiagnostics: async () => null,
        downloadPluginLog: async () => false,
      },
    });

    await act(async () => {
      await result.current?.exportLogs();
    });

    expect(successToast).toHaveBeenLastCalledWith("日志包已导出。", {
      id: undefined,
      description: "/home/ora/ora-logs.zip",
      action: undefined,
    });
  });

  it("clears the loading timer when an export finishes quickly so no stale loading toast appears", async () => {
    vi.useFakeTimers();
    const loadingToast = vi
      .spyOn(toast, "loading")
      .mockImplementation(() => "id");
    const successToast = vi
      .spyOn(toast, "success")
      .mockImplementation(() => "id");
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");

    let shouldFail = false;
    const { result } = renderExportHook({
      ...createStubPlatform(),
      diagnosticLogs: {
        exportLogs: async (options?: DiagnosticExportOptions) => {
          options?.onExportStart?.("/tmp/fast-logs.zip");
          if (shouldFail) {
            throw new Error("boom");
          }
          return "/tmp/fast-logs.zip";
        },
        exportSessionDiagnostics: async () => null,
        downloadPluginLog: async () => false,
      },
    });

    await act(async () => {
      await result.current?.exportLogs();
    });
    act(() => {
      vi.advanceTimersByTime(DIAGNOSTIC_EXPORT_LOADING_DELAY_MS * 2);
    });
    expect(successToast).toHaveBeenCalledOnce();
    expect(loadingToast).not.toHaveBeenCalled();

    shouldFail = true;
    await act(async () => {
      await result.current?.exportLogs();
    });
    act(() => {
      vi.advanceTimersByTime(DIAGNOSTIC_EXPORT_LOADING_DELAY_MS * 2);
    });
    expect(errorToast).toHaveBeenCalledOnce();
    expect(loadingToast).not.toHaveBeenCalled();
  });

  it("replaces the delayed loading toast in place when a slow export fails", async () => {
    vi.useFakeTimers();
    const loadingToast = vi
      .spyOn(toast, "loading")
      .mockImplementation(() => "id");
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    let rejectExport: ((error: unknown) => void) | undefined;

    const { result } = renderExportHook({
      ...createStubPlatform(),
      diagnosticLogs: {
        exportLogs: (options?: DiagnosticExportOptions) =>
          new Promise<string | null>((_resolve, reject) => {
            options?.onExportStart?.("/tmp/slow-fail.zip");
            rejectExport = reject;
          }),
        exportSessionDiagnostics: async () => null,
        downloadPluginLog: async () => false,
      },
    });

    let pending: Promise<void> | undefined;
    act(() => {
      pending = result.current?.exportLogs();
    });
    act(() => {
      vi.advanceTimersByTime(DIAGNOSTIC_EXPORT_LOADING_DELAY_MS);
    });
    expect(loadingToast).toHaveBeenCalledOnce();
    const loadingToastId = loadingToast.mock.calls[0]?.[1]?.id;
    expect(loadingToastId).toBeDefined();

    await act(async () => {
      rejectExport?.(
        new RemoteContractError(
          {
            code: "diagnostic_export_storage_full",
            requestId: "req-99",
            params: {},
          },
          {},
        ),
      );
      await pending;
    });

    expect(errorToast).toHaveBeenCalledWith(
      "磁盘空间不足，请清理空间或换到其他磁盘后重试。",
      { id: loadingToastId },
    );
  });
});

import { toast } from "@ora/ui";
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { appI18n } from "../../i18n/i18n-instance";
import {
  PathSelectionInProgressError,
  PlatformProvider,
  type DiagnosticLogsCapability,
} from "../../platform";
import { createStubPlatform } from "../../test/stub-platform";
import { usePluginLogDownload } from "./use-plugin-log-download";

function fixture() {
  const downloadPluginLog =
    vi.fn<DiagnosticLogsCapability["downloadPluginLog"]>();
  const platform = {
    ...createStubPlatform(),
    diagnosticLogs: {
      exportLogs: async () => null,
      exportSessionDiagnostics: async () => null,
      downloadPluginLog,
    },
  };
  const { result } = renderHook(() => usePluginLogDownload("test.one", "One"), {
    wrapper: ({ children }) => (
      <PlatformProvider adapter={platform}>{children}</PlatformProvider>
    ),
  });
  return { result, downloadPluginLog };
}

beforeEach(async () => {
  await appI18n.changeLanguage("zh-CN");
  vi.spyOn(toast, "info").mockReturnValue("id");
  vi.spyOn(toast, "success").mockReturnValue("id");
  vi.spyOn(toast, "error").mockReturnValue("id");
});

afterEach(() => {
  vi.restoreAllMocks();
});

it.each(["noLogs", "readFailed", "destinationBusy", "saveFailed"] as const)(
  "reports %s without a false success and permits a retry",
  async (reason) => {
    const { result, downloadPluginLog } = fixture();
    downloadPluginLog.mockResolvedValueOnce(reason).mockResolvedValueOnce(true);
    await act(() => result.current!.download());
    expect(result.current!.isDownloading).toBe(false);
    expect(toast.success).not.toHaveBeenCalled();
    expect(reason === "noLogs" ? toast.info : toast.error).toHaveBeenCalledWith(
      appI18n.t(`settings.plugins.${reason}`),
    );
    if (reason === "noLogs") expect(toast.error).not.toHaveBeenCalled();
    await act(() => result.current!.download());
    expect(toast.success).toHaveBeenCalledOnce();
  },
);

it("explains an open file dialog and allows retry after it closes", async () => {
  const { result, downloadPluginLog } = fixture();
  downloadPluginLog
    .mockRejectedValueOnce(new PathSelectionInProgressError())
    .mockResolvedValueOnce(true);

  await act(() => result.current!.download());
  expect(toast.info).toHaveBeenCalledWith(
    "已有文件选择框打开，请先完成或取消选择。",
  );
  expect(toast.error).not.toHaveBeenCalled();
  expect(toast.success).not.toHaveBeenCalled();
  expect(result.current!.isDownloading).toBe(false);

  await act(() => result.current!.download());
  expect(toast.success).toHaveBeenCalledOnce();
});

it("ignores duplicate clicks, cancels silently and recovers from unexpected host errors", async () => {
  const { result, downloadPluginLog } = fixture();
  let cancel!: (value: boolean) => void;
  downloadPluginLog
    .mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          cancel = resolve;
        }),
    )
    .mockRejectedValueOnce(new Error("private/path"));
  let first!: Promise<void>;
  act(() => {
    first = result.current!.download();
    void result.current!.download();
  });
  expect(result.current!.isDownloading).toBe(true);
  expect(downloadPluginLog).toHaveBeenCalledOnce();
  await act(async () => {
    cancel(false);
    await first;
  });
  expect(toast.info).not.toHaveBeenCalled();
  expect(toast.error).not.toHaveBeenCalled();
  expect(toast.success).not.toHaveBeenCalled();
  await act(() => result.current!.download());
  expect(toast.error).toHaveBeenCalledWith(
    appI18n.t("settings.plugins.logDownloadFailed"),
  );
  expect(result.current!.isDownloading).toBe(false);
});

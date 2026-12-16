import { toast } from "@ora/ui";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { appI18n } from "../../i18n/i18n-instance";
import { PlatformProvider, type PlatformAdapter } from "../../platform";
import { createStubPlatform } from "../../test/stub-platform";
import { DiagnosticLogsSettings } from "./diagnostic-logs-settings";

describe("DiagnosticLogsSettings", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("en-US");
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("renders nothing when the host cannot export diagnostic logs", () => {
    const { container } = renderSettings(createStubPlatform());

    expect(container).toBeEmptyDOMElement();
  });

  it("exports all logs through the shared host capability and confirms", async () => {
    const user = userEvent.setup();
    const successToast = vi
      .spyOn(toast, "success")
      .mockImplementation(() => "id");
    let finishDownload: ((savedPath: string | null) => void) | undefined;
    const exportLogs = vi.fn(
      () =>
        new Promise<string | null>((resolve) => {
          finishDownload = resolve;
        }),
    );
    renderSettings({
      ...createStubPlatform(),
      diagnosticLogs: {
        exportLogs,
        exportSessionDiagnostics: async () => null,
        downloadPluginLog: async () => false,
      },
    });

    await user.click(screen.getByRole("button", { name: "Export logs" }));

    expect(exportLogs).toHaveBeenCalledOnce();
    expect(screen.getByRole("button", { name: "Exporting…" })).toBeDisabled();
    // Resolve inside act so the hook's pending-state reset stays within the test boundary.
    await act(async () => {
      finishDownload?.("/home/ora/ora-logs.zip");
    });
    expect(successToast).toHaveBeenCalledWith(
      "Log package exported.",
      expect.objectContaining({
        description: "/home/ora/ora-logs.zip",
      }),
    );
    expect(screen.getByRole("button", { name: "Export logs" })).toBeEnabled();
  });

  it("tells the user what the package may contain before they export", () => {
    renderSettings({
      ...createStubPlatform(),
      diagnosticLogs: {
        exportLogs: async () => "/home/ora/ora-logs.zip",
        exportSessionDiagnostics: async () => "/home/ora/ora-diagnostics.zip",
        downloadPluginLog: async () => false,
      },
    });

    const notice = screen.getByText(/may contain local paths/);
    expect(notice).toHaveTextContent(
      /unredacted credentials, access tokens or signatures/,
    );
    // The credential warning is required in both languages, so it must not exist in one only.
    expect(
      appI18n.t("settings.privacy.exportLogsNotice", { lng: "zh-CN" }),
    ).toContain("未脱敏的凭据、访问令牌或签名");
  });

  it("stays quiet when the save dialog is dismissed", async () => {
    const user = userEvent.setup();
    const successToast = vi
      .spyOn(toast, "success")
      .mockImplementation(() => "id");
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    renderSettings({
      ...createStubPlatform(),
      diagnosticLogs: {
        exportLogs: async () => null,
        exportSessionDiagnostics: async () => null,
        downloadPluginLog: async () => false,
      },
    });

    await user.click(screen.getByRole("button", { name: "Export logs" }));

    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Export logs" })).toBeEnabled(),
    );
    expect(successToast).not.toHaveBeenCalled();
    expect(errorToast).not.toHaveBeenCalled();
  });

  it("reports a failed export with the shared error toast", async () => {
    const user = userEvent.setup();
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    renderSettings({
      ...createStubPlatform(),
      diagnosticLogs: {
        downloadPluginLog: async () => false,
        exportSessionDiagnostics: async () => null,
        exportLogs: async () => {
          throw new Error("copy failed");
        },
      },
    });

    await user.click(screen.getByRole("button", { name: "Export logs" }));

    await waitFor(() =>
      expect(errorToast).toHaveBeenCalledWith(
        "Could not export. Try again later.",
        { id: undefined },
      ),
    );
    expect(screen.getByRole("button", { name: "Export logs" })).toBeEnabled();
  });
});

/** Renders the section against an explicit platform so capability gating is exercised directly. */
function renderSettings(platform: PlatformAdapter) {
  return render(
    <PlatformProvider adapter={platform}>
      <DiagnosticLogsSettings />
    </PlatformProvider>,
  );
}

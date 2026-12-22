import { createChatStore } from "@ora/chat";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { appI18n } from "../../i18n/i18n-instance";
import type { ReleaseNote } from "../../lib/release-note";
import {
  PlatformProvider,
  type DesktopUpdateStatus,
  type DesktopUpdateImpact,
} from "../../platform";
import { useUiStore } from "../../state/stores/ui-store";
import { createTestClient } from "../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createStubPlatform } from "../../test/stub-platform";
import { DesktopUpdateNotice } from "../workspace/desktop-update-notice";
import { SettingsDialog } from "./settings-dialog";

const RECORD_KEY = "ora.releaseNotes.promptedVersion";

/** Stands in for the notes and version that the Desktop build injects, before the modules load. */
vi.hoisted(() => {
  const note = (version: string) => ({
    version,
    date: "2026-12-10",
    entries: [
      { category: "fix", "zh-CN": `已装 ${version}`, "en-US": version },
    ],
  });
  Object.assign(globalThis, {
    __ORA_APP_VERSION__: "0.7.0",
    __ORA_RELEASE_NOTES__: [note("0.7.0"), note("0.6.0")],
  });
});

const OFFERED: ReleaseNote = {
  version: "0.8.0",
  date: "2027-01-12",
  entries: [{ category: "feature", "zh-CN": "可更新内容", "en-US": "Offered" }],
};

/** Renders the update UI on a host that can publish an updated status snapshot. */
function renderDialog(
  initialStatus: DesktopUpdateStatus,
  withNotice = false,
  initialImpact: DesktopUpdateImpact = { kind: "known", work: [] },
) {
  let status = initialStatus;
  let impact = initialImpact;
  const listeners = new Set<(next: DesktopUpdateStatus) => void>();
  const install = vi.fn().mockResolvedValue(undefined);
  const client = createTestClient({});
  const AppProviders = createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );
  const platform = {
    ...createStubPlatform(),
    updates: {
      getStatus: async () => status,
      getImpact: async () => impact,
      prepareConfirmation: async () => ({
        impact,
        token: impact.kind === "known" ? "token" : null,
      }),
      install,
      check: async () => undefined,
      onStatus: async (listener: (next: DesktopUpdateStatus) => void) => {
        listeners.add(listener);
        return () => {
          listeners.delete(listener);
        };
      },
    },
  };
  const { unmount } = render(
    <>
      {withNotice && <DesktopUpdateNotice />}
      <SettingsDialog />
    </>,
    {
      wrapper: ({ children }: { children: ReactNode }) => (
        <PlatformProvider adapter={platform}>
          <AppProviders>{children}</AppProviders>
        </PlatformProvider>
      ),
    },
  );
  return {
    install,
    setImpact: (next: DesktopUpdateImpact) => {
      impact = next;
    },
    listeners,
    unmount,
    publish: (next: DesktopUpdateStatus) => {
      status = next;
      for (const listener of listeners) listener(next);
    },
  };
}

describe("SettingsDialog release notes", () => {
  beforeEach(async () => {
    window.localStorage.clear();
    window.localStorage.setItem(RECORD_KEY, "0.7.0");
    await appI18n.changeLanguage("zh-CN");
    useUiStore.setState({
      settingsOpen: true,
      settingsCategory: "appearance",
    });
  });

  it("announces host updates without opening Settings or installing a release", async () => {
    const user = userEvent.setup();
    useUiStore.setState({ settingsOpen: false });
    const { install, listeners, publish, unmount } = renderDialog(
      { kind: "current" },
      true,
    );
    await waitFor(() => expect(listeners.size).toBe(1));
    expect(screen.queryByRole("button", { name: "查看更新" })).toBeNull();

    const first: DesktopUpdateStatus = {
      kind: "ready",
      version: "0.8.0",
      notes: [OFFERED],
    };
    act(() => publish(first));
    expect(screen.getByRole("status").textContent).toBe("发现新版本 Ora 0.8.0");
    await user.click(screen.getByRole("button", { name: "忽略此版本" }));
    act(() => publish({ ...first }));
    expect(screen.queryByRole("button", { name: "查看更新" })).toBeNull();

    unmount();
    const restarted = renderDialog(first, true);
    await waitFor(() => expect(restarted.listeners.size).toBe(1));
    expect(screen.queryByRole("button", { name: "查看更新" })).toBeNull();

    act(() => useUiStore.getState().setSettingsOpen(true));
    const ignoredBadge = await screen.findByTestId("desktop-update-badge");
    expect(ignoredBadge.querySelector("[class*='animate-pulse']")).toBeNull();
    expect(
      screen
        .getByRole("button", { name: "Ora 0.7.0，有可用更新" })
        .hasAttribute("disabled"),
    ).toBe(false);
    act(() => useUiStore.getState().setSettingsOpen(false));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    act(() =>
      restarted.publish({ kind: "ready", version: "0.9.0", notes: [] }),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("status").textContent).toBe("发现新版本 Ora 0.9.0");
    await user.tab();
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "查看更新" }),
    );
    await user.keyboard("{Enter}");

    expect(
      await screen.findByRole("region", { name: "可更新到 Ora 0.9.0" }),
    ).not.toBeNull();
    expect(install).not.toHaveBeenCalled();
    expect(
      screen
        .getByTestId("desktop-update-badge")
        .querySelector("[class*='animate-pulse']"),
    ).not.toBeNull();
    expect(restarted.install).not.toHaveBeenCalled();
  });

  it("restores a postponed reminder across an unchecked startup and shows it only after all work ends", async () => {
    useUiStore.setState({ settingsOpen: false });
    window.localStorage.setItem(
      "ora.desktopUpdate.deferredVersion",
      JSON.stringify({ version: "0.8.0", phase: "waiting" }),
    );
    const work = {
      kind: "known" as const,
      work: [
        {
          kind: "run",
          id: "r1",
          identity: "r1-generation",
          name: "Workflow",
          status: "waiting_input",
        },
      ],
    };
    const first = renderDialog({ kind: "unchecked" }, true, work);
    await waitFor(() => expect(first.listeners.size).toBe(1));
    expect(
      window.localStorage.getItem("ora.desktopUpdate.deferredVersion"),
    ).toContain("waiting");
    const ready: DesktopUpdateStatus = {
      kind: "ready",
      version: "0.8.0",
      notes: [],
    };
    await act(async () => first.publish(ready));
    expect(screen.queryByRole("button", { name: "查看更新" })).toBeNull();
    await act(async () => {
      first.setImpact({ kind: "unknown" });
      await new Promise((resolve) => setTimeout(resolve, 1600));
    });
    expect(screen.queryByRole("button", { name: "查看更新" })).toBeNull();
    first.setImpact({ kind: "known", work: [] });
    await waitFor(
      () =>
        expect(screen.getByRole("status").textContent).toBe(
          "工作已结束，可以更新 Ora 0.8.0",
        ),
      { timeout: 3000 },
    );
    expect(first.install).not.toHaveBeenCalled();
    first.unmount();
    const restarted = renderDialog(ready, true);
    await waitFor(() => expect(restarted.listeners.size).toBe(1));
    expect(screen.queryByRole("button", { name: "查看更新" })).toBeNull();
    expect(restarted.install).not.toHaveBeenCalled();
  });

  it("shows a manual update notice that leads to instructions without an install action", async () => {
    const user = userEvent.setup();
    useUiStore.setState({ settingsOpen: false });
    const { install } = renderDialog(
      {
        kind: "manual_update",
        version: "0.8.0",
        notes: [OFFERED],
        reason: "system_package",
      },
      true,
    );

    await user.click(await screen.findByRole("button", { name: "查看更新" }));

    const release = await screen.findByRole("region", {
      name: "可更新到 Ora 0.8.0",
    });
    expect(within(release).getByText(/软件包管理器/)).not.toBeNull();
    expect(
      within(release).queryByRole("button", { name: "立即更新" }),
    ).toBeNull();
    expect(install).not.toHaveBeenCalled();
  });

  it.each<DesktopUpdateStatus>([
    { kind: "checking" },
    { kind: "downloading", version: "0.8.0", downloaded: 1, total: 2 },
    { kind: "failed", operation: "check", message: "offline" },
  ])(
    "keeps the floating card hidden while the updater is $kind",
    async (status) => {
      useUiStore.setState({ settingsOpen: false });
      const { listeners, publish } = renderDialog({ kind: "current" }, true);
      await waitFor(() => expect(listeners.size).toBe(1));

      act(() => publish(status));

      expect(screen.getByRole("status").textContent).toBe("");
      expect(screen.queryByRole("button", { name: "查看更新" })).toBeNull();
    },
  );

  it.each<DesktopUpdateStatus>([
    { kind: "ready", version: "0.8.0", notes: [OFFERED] },
    {
      kind: "manual_update",
      version: "0.8.0",
      reason: "system_package",
      notes: [OFFERED],
    },
  ])(
    "opens the offered release above a history that does not list it: $kind",
    async (status) => {
      const user = userEvent.setup();
      const { install } = renderDialog(status);

      await user.click(
        await screen.findByRole("button", { name: "Ora 0.7.0，有可用更新" }),
      );

      const offered = await screen.findByRole("region", {
        name: "可更新到 Ora 0.8.0",
      });
      const target =
        status.kind === "ready"
          ? within(offered).getByRole("button", { name: "立即更新" })
          : offered;
      expect(document.activeElement).toBe(target);
      await user.click(
        screen.getByRole("button", { name: "Ora 0.7.0，有可用更新" }),
      );
      if (status.kind === "ready") {
        const confirmation = await screen.findByRole("alertdialog", {
          name: "安装 Ora 0.8.0",
        });
        expect(install).not.toHaveBeenCalled();
        await user.click(
          within(confirmation).getByRole("button", { name: "取消" }),
        );
      } else {
        expect(document.activeElement).toBe(target);
        expect(screen.queryByRole("alertdialog")).toBeNull();
      }

      expect(within(offered).getByText("可更新内容")).not.toBeNull();
      const installed = screen.getByRole("region", { name: "0.7.0" });
      expect(
        offered.compareDocumentPosition(installed) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).not.toBe(0);
      expect(offered.contains(installed)).toBe(false);
      // The offered version appears once, inside its own block.
      expect(
        screen
          .getAllByRole("heading", { level: 3 })
          .map((heading) => heading.textContent),
      ).toEqual(["可更新到 Ora 0.8.0", "0.8.0", "0.7.0", "0.6.0"]);
      expect(offered.contains(screen.getByText("可更新内容"))).toBe(true);
      expect(window.localStorage.getItem(RECORD_KEY)).toBe("0.7.0");
      expect(install).not.toHaveBeenCalled();
    },
  );
});

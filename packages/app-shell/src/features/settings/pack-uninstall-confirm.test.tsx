import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { expect, it, vi } from "vitest";
import { toast } from "@ora/ui";
import { showPackUninstallOutcome } from "./pack-uninstall-feedback";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { ContractsClientContext } from "../../contracts-client-context";
import { createTestClient } from "../../test/contracts-transport";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import { createSkillMemory, skillHandlers } from "../../test/memory/skills";
import { PackUninstallConfirm } from "./pack-uninstall-confirm";
import type { UninstallPackRequest } from "@ora/contracts";

it.each([true, false])(
  "discloses and confirms only selected upgraded Hook members (has deinit: %s)",
  async (hasDeinit) => {
    expect(appI18n.isInitialized).toBe(true);
    const packId = "official/pack";
    const automatic = "official/automatic";
    const optional = "official/optional-hook";
    const shared = "official/shared";
    const state = createPluginMemory();
    state.packUninstallPlans.set(packId, {
      remove: [automatic],
      preserve: [
        {
          memberId: optional,
          reason: "version_changed",
          state: { state: "version_changed", currentVersion: "2.0.0" },
        },
        {
          memberId: shared,
          reason: "shared_by_other_pack",
          state: { state: "expected_and_present" },
        },
      ],
      alreadyMissing: [],
      hooks: [
        {
          memberId: optional,
          version: "2.0.0",
          executable: "cleanup.exe",
          hasDeinit,
          deinitArgs: hasDeinit ? ["--cleanup"] : [],
        },
      ],
    });
    const uninstallPack = vi.fn(async (request: UninstallPackRequest) => ({
      packId: request.packId,
      removedMemberIds: [],
      preservedMembers: [],
      alreadyMissingMemberIds: [],
      hookDeinitReports: [],
      hookConfigurationRetainedMemberIds: [],
      failed: null,
    }));
    const client = createTestClient({
      ...pluginHandlers(state),
      ...workflowHandlers(createWorkflowMemory()),
      ...skillHandlers(createSkillMemory()),
      uninstallPack,
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <QueryClientProvider client={queryClient}>
        <ContractsClientContext.Provider value={client}>
          <AppI18nProvider>
            <PackUninstallConfirm
              packId={packId}
              open
              busy={false}
              onOpenChange={() => undefined}
              onConfirm={(request) => {
                void client.plugin.uninstallPack(request);
              }}
            />
          </AppI18nProvider>
        </ContractsClientContext.Provider>
      </QueryClientProvider>,
    );
    const dialog = await screen.findByRole("alertdialog");
    const user = userEvent.setup();
    const checkbox = await within(dialog).findByRole("checkbox", {
      name: /optional-hook/,
    });
    expect(within(dialog).queryByText(/cleanup.exe/)).not.toBeInTheDocument();
    expect(
      within(dialog).queryByRole("checkbox", { name: /shared/ }),
    ).not.toBeInTheDocument();
    await user.click(checkbox);
    if (hasDeinit) {
      expect(
        await within(dialog).findByText(/cleanup.exe/),
      ).toBeInTheDocument();
      expect(
        within(dialog).getByText(/2\.0\.0.*--cleanup/),
      ).toBeInTheDocument();
    } else {
      expect(
        await within(dialog).findByText(
          /未声明清理命令|declares no cleanup command/,
        ),
      ).toBeInTheDocument();
      expect(within(dialog).queryByText(/cleanup.exe/)).not.toBeInTheDocument();
    }
    await user.click(
      within(dialog).getByRole("checkbox", {
        name: /保留已独立升级成员的配置数据|Keep configuration data for independently upgraded members/,
      }),
    );
    const confirm = within(dialog).getByRole("button", {
      name: /确认卸载|^Uninstall$/,
    });
    await waitFor(() => expect(confirm).toBeEnabled());
    await user.click(confirm);
    expect(uninstallPack).toHaveBeenCalledWith(
      {
        packId,
        dataDisposition: "delete",
        expectedRemoveMemberIds: [automatic],
        forceRemoveMemberIds: [optional],
        forceRemoveDataDisposition: "retain",
        acknowledgedHooks: hasDeinit
          ? [
              {
                memberId: optional,
                version: "2.0.0",
                executable: "cleanup.exe",
                hasDeinit: true,
                deinitArgs: ["--cleanup"],
              },
            ]
          : [],
      },
      undefined,
    );
  },
);

it("keeps failed Hook cleanup details until the user closes the global feedback", () => {
  const errorToast = vi.spyOn(toast, "error").mockReturnValue("hook-cleanup");
  try {
    showPackUninstallOutcome(
      {
        packId: "official/pack",
        removedMemberIds: ["official/hook"],
        preservedMembers: [],
        alreadyMissingMemberIds: [],
        hookConfigurationRetainedMemberIds: [],
        hookDeinitReports: [
          {
            pluginId: "official/hook",
            phase: "deinit",
            executable: "cleanup.exe",
            outcome: {
              state: "failed",
              exitCode: null,
              durationMs: 120000,
              reason: "timed out",
            },
            output: "cleanup diagnostic",
            outputTruncated: true,
          },
        ],
        failed: {
          memberId: "official/later",
          errorCode: "plugin_uninstall_directory_occupied",
        },
      },
      appI18n.t.bind(appI18n),
    );
    const [title, options] = errorToast.mock.calls[0]!;
    expect(title).toMatch(/集合包部分卸载失败|Pack uninstall incomplete/);
    expect(title).toContain(
      appI18n.t("errors.plugin_uninstall_directory_occupied"),
    );
    expect(options).toMatchObject({
      duration: Number.POSITIVE_INFINITY,
      closeButton: true,
    });
    render(<>{options?.description}</>);
    expect(screen.getByText("official/hook")).toBeInTheDocument();
    expect(screen.getByText("timed out")).toBeInTheDocument();
    expect(screen.getByText("cleanup diagnostic")).toBeInTheDocument();
  } finally {
    errorToast.mockRestore();
  }
});

it("retains the Hook restart reminder after a later member fails", () => {
  const errorToast = vi
    .spyOn(toast, "error")
    .mockReturnValue("partial-uninstall");
  try {
    showPackUninstallOutcome(
      {
        packId: "official/pack",
        removedMemberIds: ["official/hook"],
        preservedMembers: [],
        alreadyMissingMemberIds: [],
        hookConfigurationRetainedMemberIds: [],
        hookDeinitReports: [
          {
            pluginId: "official/hook",
            phase: "deinit",
            executable: "cleanup.exe",
            outcome: { state: "succeeded", durationMs: 1 },
            output: "",
            outputTruncated: false,
          },
        ],
        failed: {
          memberId: "official/later",
          errorCode: "plugin_uninstall_directory_occupied",
        },
      },
      appI18n.t.bind(appI18n),
    );
    const [title, options] = errorToast.mock.calls[0]!;
    expect(title).toContain(
      appI18n.t("errors.plugin_uninstall_directory_occupied"),
    );
    render(<>{options?.description}</>);
    expect(
      screen.getByText(appI18n.t("settings.plugins.packUninstallHookRestart")),
    ).toBeInTheDocument();
  } finally {
    errorToast.mockRestore();
  }
});

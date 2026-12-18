import { act, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { createTestQueryClient } from "../../test/hook-harness";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ContractsClient, SkillImportSession } from "@ora/contracts";
import {
  createTestClient,
  type OperationHandler,
} from "../../test/contracts-transport";
import "../../i18n/i18n-instance";
import { ContractsClientContext } from "../../contracts-client-context";
import { AppI18nProvider } from "../../i18n/i18n";
import { PlatformProvider, type PlatformAdapter } from "../../platform";
import { useSurfaceStore } from "../../state/stores/surface-store";
import { createSurfaceTestPlatform } from "../../test/surface-test-platform";
import { SurfaceDownloadPrompt } from "./surface-download-prompt";

/** A prepared import session with no candidates; enough for the review dialog to open. */
const SESSION: SkillImportSession = {
  createdAt: 1n,
  sessionId: "session-1",
  status: "prepared" as const,
  candidates: [],
  progress: { total: 0, processed: 0, results: [] },
};

/** Prepared-import fixture checked against the production operation request and response types. */
function createFixture() {
  const handlers = {
    listInstalledPlugins: async () => ({ plugins: [] }),
    getSkillImport: vi.fn<OperationHandler<"getSkillImport">>(async () => ({
      session: SESSION,
    })),
    cancelSkillImport: vi.fn<OperationHandler<"cancelSkillImport">>(
      async ({ sessionId }) => ({ sessionId, cancelled: true }),
    ),
  };
  return { handlers, client: createTestClient(handlers) };
}

function choiceEvent(downloadId: number, fileName: string) {
  return {
    type: "downloadChoice" as const,
    instance: 1,
    pluginId: "official/acme.hub",
    downloadId,
    pageOrigin: "https://www.example.com",
    fileName,
    sizeBytes: 2048,
    actions: ["import_skill" as const, "save_as" as const],
  };
}

function renderPrompt(platform: PlatformAdapter, client: ContractsClient) {
  return render(
    <PlatformProvider adapter={platform}>
      <ContractsClientContext.Provider value={client}>
        <QueryClientProvider client={createTestQueryClient()}>
          <AppI18nProvider>
            <SurfaceDownloadPrompt />
          </AppI18nProvider>
        </QueryClientProvider>
      </ContractsClientContext.Provider>
    </PlatformProvider>,
  );
}

beforeEach(() => {
  useSurfaceStore.setState({
    embeddedSupported: null,
    records: {},
    failures: {},
    sidePanelInstance: null,
    downloadPrompts: [],
  });
});

describe("SurfaceDownloadPrompt", () => {
  it("resolves import_skill and opens the skill-import review", async () => {
    const user = userEvent.setup();
    const host = createSurfaceTestPlatform({ embedded: false });
    host.surfaces.resolveDownload.mockResolvedValue({
      action: "import_skill",
      importSessionId: "session-1",
    });
    const { client, handlers } = createFixture();
    renderPrompt(host.platform, client);

    act(() =>
      useSurfaceStore.getState().applyEvent(choiceEvent(5, "pack.zip")),
    );
    expect(screen.getByText(/pack\.zip/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "导入为技能" }));

    await waitFor(() =>
      expect(screen.getByText("导入技能")).toBeInTheDocument(),
    );
    // The marketplace comes back only after the review dialog closes, so it
    // never covers the review.
    expect(host.surfaces.open).not.toHaveBeenCalled();
    expect({
      resolved: host.surfaces.resolveDownload.mock.calls,
      fetched: handlers.getSkillImport.mock.calls,
      prompts: useSurfaceStore.getState().downloadPrompts,
    }).toEqual({
      resolved: [[5, "import_skill"]],
      fetched: [[{ sessionId: "session-1" }, undefined]],
      prompts: [],
    });

    // "Re-choose" means going back to the marketplace for another package: the
    // review closes and the surface returns to the front.
    await user.click(screen.getByRole("button", { name: "重新选择" }));
    await waitFor(() =>
      expect(screen.queryByText("导入技能")).not.toBeInTheDocument(),
    );
    expect(host.surfaces.open).toHaveBeenCalledWith(
      { pluginId: "official/acme.hub" },
      "windowed",
    );
  });

  it("keeps the prompt open when the save dialog is cancelled, then saves", async () => {
    const user = userEvent.setup();
    const host = createSurfaceTestPlatform({ embedded: false });
    const selectSavePath = vi
      .fn()
      .mockResolvedValueOnce(null)
      .mockResolvedValueOnce("/home/user/pack.zip");
    const platform = { ...host.platform, selectSavePath };
    renderPrompt(platform, createFixture().client);

    act(() =>
      useSurfaceStore.getState().applyEvent(choiceEvent(6, "pack.zip")),
    );

    // The cancelled native dialog leaves the prompt open and resolves nothing.
    await user.click(screen.getByRole("button", { name: "另存为…" }));
    expect(host.surfaces.resolveDownload).not.toHaveBeenCalled();
    expect(screen.getByText(/pack\.zip/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "另存为…" }));
    await waitFor(() =>
      expect(useSurfaceStore.getState().downloadPrompts).toEqual([]),
    );
    expect(host.surfaces.resolveDownload.mock.calls).toEqual([
      [6, "save_as", "/home/user/pack.zip"],
    ]);
    // The chain ended with the save: the buried marketplace comes back to the front.
    expect(host.surfaces.open).toHaveBeenCalledWith(
      { pluginId: "official/acme.hub" },
      "windowed",
    );
  });

  it("discards a dismissed download and shows queued prompts one at a time", async () => {
    const user = userEvent.setup();
    const host = createSurfaceTestPlatform({ embedded: false });
    renderPrompt(host.platform, createFixture().client);

    act(() => {
      useSurfaceStore.getState().applyEvent(choiceEvent(7, "first.zip"));
      useSurfaceStore.getState().applyEvent(choiceEvent(8, "second.zip"));
    });
    expect(screen.getByText(/first\.zip/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "忽略" }));

    await waitFor(() =>
      expect(screen.getByText(/second\.zip/)).toBeInTheDocument(),
    );
    expect(host.surfaces.discardDownload.mock.calls).toEqual([[7]]);
    // A queued prompt keeps the dialog chain going, so no restore happens yet.
    expect(host.surfaces.open).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "忽略" }));

    await waitFor(() =>
      expect(useSurfaceStore.getState().downloadPrompts).toEqual([]),
    );
    // Answering the last prompt hands the screen back to the marketplace.
    expect(host.surfaces.open).toHaveBeenCalledWith(
      { pluginId: "official/acme.hub" },
      "windowed",
    );
  });

  it("opens the import review when an automatic import completes", async () => {
    const host = createSurfaceTestPlatform({ embedded: false });
    const { client, handlers } = createFixture();
    renderPrompt(host.platform, client);
    // Let the event subscription settle before emitting.
    await act(async () => {
      await Promise.resolve();
    });

    await act(async () => {
      host.emit({
        type: "downloadCompleted",
        instance: 1,
        pluginId: "official/acme.hub",
        downloadId: 9,
        fileName: "skill.zip",
        action: "import_skill",
        importSessionId: "session-1",
      });
      await Promise.resolve();
    });

    await waitFor(() =>
      expect(screen.getByText("导入技能")).toBeInTheDocument(),
    );
    expect(handlers.getSkillImport.mock.calls).toEqual([
      [{ sessionId: "session-1" }, undefined],
    ]);
  });
});

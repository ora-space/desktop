import { createChatStore } from "@ora/chat";
import { RemoteContractError, type ContractsClient } from "@ora/contracts";
import { toast } from "@ora/ui";
import { PlatformProvider, type PlatformAdapter } from "../../platform";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { appI18n } from "../../i18n/i18n-instance";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import { useUiStore } from "../../state/stores/ui-store";
import { leaveSettings } from "../../state/stores/settings-leave";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import { createSkillMemory, skillHandlers } from "../../test/memory/skills";
import {
  createSettingsMemory,
  settingsHandlers,
} from "../../test/memory/settings";
import { createStubPlatform } from "../../test/stub-platform";
import { SettingsDialog } from "./settings-dialog";

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return {
    ...createPluginMemory(),
    ...createSettingsMemory(),
    ...createSkillMemory(),
  };
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    ...pluginHandlers(state),
    ...settingsHandlers(state),
    ...skillHandlers(state),
  };
}

describe("SettingsDialog developer options", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("en-US");
    useUiStore.setState({ settingsOpen: true });
  });

  it("keeps Developer options reachable and reveals log level in place after enabling developer mode", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    renderDialog(client);

    expect(
      screen.getByRole("button", { name: "Developer options" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Advanced" }),
    ).not.toBeInTheDocument();
    await userEvent.click(
      screen.getByRole("button", { name: "Developer options" }),
    );
    const developerModeSwitch = await screen.findByRole("switch", {
      name: "Developer mode",
    });
    expect(developerModeSwitch).toBeEnabled();
    expect(
      screen.queryByRole("combobox", { name: "Log level" }),
    ).not.toBeInTheDocument();
    await userEvent.click(developerModeSwitch);
    expect(
      await screen.findByRole("combobox", { name: "Log level" }),
    ).toBeInTheDocument();
  });

  it("keeps Developer options reachable and hides log level when the initial read fails", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    clientHandlers.getDeveloperMode = vi
      .fn()
      .mockRejectedValue(new Error("read failed"));
    renderDialog(client);

    expect(
      screen.getByRole("button", { name: "Developer options" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Advanced" }),
    ).not.toBeInTheDocument();
    await userEvent.click(
      screen.getByRole("button", { name: "Developer options" }),
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "could not be loaded",
    );
    expect(
      screen.getByRole("switch", { name: "Developer mode" }),
    ).toHaveAttribute("aria-disabled", "true");
    expect(
      screen.queryByRole("combobox", { name: "Log level" }),
    ).not.toBeInTheDocument();
  });

  it("shows the switch and authoritative effective log level together when enabled", async () => {
    const state = createFixtureState();
    state.developerMode = { enabled: true };
    state.runtimeLogLevel = {
      configuredLevel: "info",
      effectiveLevel: "trace",
    };
    renderDialog(createTestClient(createFixtureHandlers(state)));

    const developerNavigation = await screen.findByRole("button", {
      name: "Developer options",
    });
    await userEvent.click(developerNavigation);

    expect(
      await screen.findByRole("switch", { name: "Developer mode" }),
    ).toBeChecked();
    const selector = await screen.findByRole("combobox", { name: "Log level" });
    expect(selector).toHaveTextContent("Trace (most detailed)");
  });

  it("stays on Developer options and hides log level after developer mode is disabled", async () => {
    const state = createFixtureState();
    state.developerMode = { enabled: true };
    renderDialog(createTestClient(createFixtureHandlers(state)));

    await userEvent.click(
      await screen.findByRole("button", { name: "Developer options" }),
    );
    expect(
      await screen.findByRole("combobox", { name: "Log level" }),
    ).toBeInTheDocument();

    await userEvent.click(
      screen.getByRole("switch", { name: "Developer mode" }),
    );
    await waitFor(() => {
      expect(
        screen.queryByRole("combobox", { name: "Log level" }),
      ).not.toBeInTheDocument();
    });
    expect(
      screen.getByRole("heading", { name: "Developer options" }),
    ).toBeInTheDocument();
    expect(
      await screen.findByRole("switch", { name: "Developer mode" }),
    ).not.toBeChecked();
    expect(
      screen.getByRole("button", { name: "Developer options" }),
    ).toBeInTheDocument();
  });

  it("offers the log export at the top of Developer options without developer mode", async () => {
    const exportLogs = vi.fn(async () => "/home/ora/ora-logs.zip");
    renderDialog(
      createTestClient(createFixtureHandlers(createFixtureState())),
      {
        ...createStubPlatform(),
        diagnosticLogs: {
          exportLogs,
          exportSessionDiagnostics: async () => null,
          downloadPluginLog: async () => false,
        },
      },
    );

    await userEvent.click(
      await screen.findByRole("button", { name: "Data & privacy" }),
    );
    expect(
      await screen.findByText("Worktree storage location"),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Export logs" }),
    ).not.toBeInTheDocument();

    await userEvent.click(
      await screen.findByRole("button", { name: "Developer options" }),
    );
    const developerModeSwitch = await screen.findByRole("switch", {
      name: "Developer mode",
    });
    expect(developerModeSwitch).not.toBeChecked();
    expect(screen.getByText(/may contain local paths/)).toBeInTheDocument();
    const exportButton = screen.getByRole("button", { name: "Export logs" });
    expect(
      exportButton.compareDocumentPosition(developerModeSwitch) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).not.toBe(0);

    await userEvent.click(exportButton);

    await waitFor(() => expect(exportLogs).toHaveBeenCalledOnce());
  });

  it("keeps the log export above developer mode and log level when developer mode is enabled", async () => {
    const state = createFixtureState();
    state.developerMode = { enabled: true };
    renderDialog(createTestClient(createFixtureHandlers(state)), {
      ...createStubPlatform(),
      diagnosticLogs: {
        exportLogs: vi.fn(async () => "/home/ora/ora-logs.zip"),
        exportSessionDiagnostics: async () => null,
        downloadPluginLog: async () => false,
      },
    });

    await userEvent.click(
      await screen.findByRole("button", { name: "Developer options" }),
    );

    const developerModeSwitch = await screen.findByRole("switch", {
      name: "Developer mode",
    });
    expect(developerModeSwitch).toBeChecked();
    const logLevelSelector = await screen.findByRole("combobox", {
      name: "Log level",
    });
    expect(screen.getByText(/may contain local paths/)).toBeInTheDocument();
    const exportButton = screen.getByRole("button", { name: "Export logs" });

    expect(
      exportButton.compareDocumentPosition(developerModeSwitch) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).not.toBe(0);
    expect(
      exportButton.compareDocumentPosition(logLevelSelector) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).not.toBe(0);
    expect(
      developerModeSwitch.compareDocumentPosition(logLevelSelector) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).not.toBe(0);
  });

  it("opens Developer options with the log export visible from the error toast action", async () => {
    useUiStore.setState({
      settingsOpen: false,
      settingsCategory: "appearance",
    });
    const exportLogs = vi.fn(async () => "/home/ora/ora-logs.zip");
    const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "id");
    const error = new RemoteContractError(
      {
        code: "internal_error",
        requestId: "00000000-0000-4000-8000-000000000001",
        params: {},
      },
      {},
    );

    function ErrorTrigger() {
      const showContractError = useContractErrorToast();
      return <button onClick={() => showContractError(error)}>Trigger</button>;
    }

    try {
      renderDialog(
        createTestClient(createFixtureHandlers(createFixtureState())),
        {
          ...createStubPlatform(),
          diagnosticLogs: {
            exportLogs,
            exportSessionDiagnostics: async () => null,
            downloadPluginLog: async () => false,
          },
        },
        <ErrorTrigger />,
      );

      expect(
        screen.queryByRole("heading", { name: "Developer options" }),
      ).not.toBeInTheDocument();

      await userEvent.click(screen.getByRole("button", { name: "Trigger" }));

      expect(errorToast).toHaveBeenCalledWith(
        expect.stringContaining("00000000-0000-4000-8000-000000000001"),
        expect.objectContaining({
          action: expect.objectContaining({ label: "Go to log export" }),
        }),
      );
      const action = errorToast.mock.calls[0]?.[1]?.action;
      if (
        action === null ||
        typeof action !== "object" ||
        !("onClick" in action)
      ) {
        throw new Error("diagnostic toast action is missing");
      }

      await act(async () => {
        action.onClick({} as Parameters<typeof action.onClick>[0]);
      });

      expect(
        await screen.findByRole("heading", { name: "Developer options" }),
      ).toBeInTheDocument();
      const developerModeSwitch = await screen.findByRole("switch", {
        name: "Developer mode",
      });
      expect(developerModeSwitch).not.toBeChecked();
      expect(
        screen.getByRole("button", { name: "Export logs" }),
      ).toBeInTheDocument();
      expect(screen.getByText(/may contain local paths/)).toBeInTheDocument();
      expect(exportLogs).not.toHaveBeenCalled();
    } finally {
      errorToast.mockRestore();
    }
  });

  it("hides the log export when the host cannot export logs", async () => {
    renderDialog(createTestClient(createFixtureHandlers(createFixtureState())));

    await userEvent.click(
      await screen.findByRole("button", { name: "Developer options" }),
    );

    expect(
      await screen.findByRole("switch", { name: "Developer mode" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Export logs" }),
    ).not.toBeInTheDocument();
  });

  it("keeps the settings draft open when minimizing a frameless window", async () => {
    const state = createFixtureState();
    addIncompleteWeatherPlugin(state);
    const user = userEvent.setup();
    const minimize = vi.fn(async () => {});
    const close = vi.fn(async () => {});
    renderDialog(createTestClient(createFixtureHandlers(state)), {
      ...createStubPlatform(),
      windowControls: {
        kind: "overlay",
        os: "windows",
        minimize,
        close,
        isMaximized: async () => false,
        subscribeMaximized: () => () => {},
        toggleMaximize: async () => {},
      },
    });

    await editWeatherConfiguration(user);
    const dialog = screen.getByRole("dialog");
    const drag = dialog.querySelector("[data-tauri-drag-region]");
    expect(drag).toBeInTheDocument();
    const button = screen.getByRole("button", { name: "Minimize" });
    expect(drag).not.toContainElement(button);
    await user.click(button);
    expect(minimize).toHaveBeenCalledTimes(1);
    expect(close).not.toHaveBeenCalled();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(screen.getByLabelText("Endpoint")).toHaveValue("https://api");
    expect(
      screen.getByRole("button", { name: "Close window" }),
    ).toHaveAttribute("title", "Close window");
    const dismiss = screen.getByRole("button", { name: "Close settings" });
    expect(dismiss).toHaveAttribute("title", "Close settings");
    await user.click(dismiss);
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
    expect(close).not.toHaveBeenCalled();
  });

  it("omits the custom caption on hosts with native controls", async () => {
    renderDialog(createTestClient(createFixtureHandlers(createFixtureState())));
    const dialog = await screen.findByRole("dialog");
    expect(dialog.querySelector("[data-tauri-drag-region]")).toBeNull();
    expect(screen.queryByRole("group", { name: "Window controls" })).toBeNull();
  });

  it("protects unsaved plugin configuration when switching settings categories", async () => {
    const state = createFixtureState();
    addIncompleteWeatherPlugin(state);
    const user = userEvent.setup();
    renderDialog(createTestClient(createFixtureHandlers(state)));

    await editWeatherConfiguration(user);
    await user.click(screen.getByRole("button", { name: "Appearance" }));

    expect(
      await screen.findByRole("alertdialog", {
        name: "Save configuration changes?",
      }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { name: "Appearance" }),
    ).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Discard" }));
    expect(
      await screen.findByRole("heading", { name: "Appearance" }),
    ).toBeInTheDocument();
  });

  // A notification click closes Settings through the same prompt as closing it by hand: keeping
  // Settings open refuses the navigation, discarding lets it go on (ora-space/desktop#938 review).
  it("asks before a notification closes Settings over unsaved plugin configuration", async () => {
    const state = createFixtureState();
    addIncompleteWeatherPlugin(state);
    const user = userEvent.setup();
    renderDialog(createTestClient(createFixtureHandlers(state)));
    await editWeatherConfiguration(user);

    let kept: Promise<boolean> = Promise.resolve(true);
    act(() => {
      kept = leaveSettings();
    });
    await screen.findByRole("alertdialog", {
      name: "Save configuration changes?",
    });
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    const keptResult = await kept;
    const openAfterCancel = useUiStore.getState().settingsOpen;

    let discarded: Promise<boolean> = Promise.resolve(false);
    act(() => {
      discarded = leaveSettings();
    });
    await user.click(await screen.findByRole("button", { name: "Discard" }));

    expect([
      keptResult,
      openAfterCancel,
      await discarded,
      useUiStore.getState().settingsOpen,
    ]).toEqual([false, true, true, false]);
  });

  // A click left without an answer would never show its reminder again.
  it("answers every waiting notification: a newer click replaces the older, and unmounting refuses", async () => {
    const state = createFixtureState();
    addIncompleteWeatherPlugin(state);
    const user = userEvent.setup();
    const view = renderDialog(createTestClient(createFixtureHandlers(state)));
    await editWeatherConfiguration(user);

    const answers: Array<[string, boolean]> = [];
    const leave = (click: string) =>
      act(async () => {
        void leaveSettings().then((closed) => answers.push([click, closed]));
      });
    await leave("first");
    const whileAsking = [...answers];
    await leave("second");
    const afterSecond = [...answers];
    await act(async () => view.unmount());

    expect([whileAsking, afterSecond, answers]).toEqual([
      [],
      [["first", false]],
      [
        ["first", false],
        ["second", false],
      ],
    ]);
  });

  it("closes Settings at once for a notification when nothing is unsaved", async () => {
    renderDialog(createTestClient(createFixtureHandlers(createFixtureState())));
    await screen.findByRole("dialog", { name: "Settings" });

    let closed: Promise<boolean> = Promise.resolve(false);
    act(() => {
      closed = leaveSettings();
    });

    expect([await closed, useUiStore.getState().settingsOpen]).toEqual([
      true,
      false,
    ]);
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
  });

  it("opens on the requested settings category when deep-linked", async () => {
    const clientHandlers: TestHandlers =
      createFixtureHandlers(createFixtureState());
    const client = createTestClient(clientHandlers);
    renderDialog(client);

    // Deep-linking writes directly to the Zustand UI store; wrap it in act so
    // the resulting SettingsDialog state update stays inside the test boundary.
    act(() => {
      useUiStore.getState().openSettingsAt("plugins");
    });

    expect(
      await screen.findByRole("heading", { name: "Plugins" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { name: "Appearance" }),
    ).not.toBeInTheDocument();
    expect(useUiStore.getState().settingsCategory).toBe("plugins");
  });

  it("navigates from a plugin-provided Skill to the source plugin details", async () => {
    const state = createFixtureState();
    state.availablePlugins.push({
      id: "official/weather",
      name: "weather",
      title: "Weather",
      kind: "skill",
      namespace: "official",
      sourceUrl: "https://github.com/ora-space/marketplace",
      origin: { kind: "official" },
      version: "1.2.0",
      description: "Weather skills",
      logo: null,
      updateStatus: "not_installed",
      compatibility: "compatible",
    });
    state.skills.push({
      id: "plugin:official/weather:forecast",
      namespace: "official/weather",
      name: "forecast",
      description: "Read the forecast",
      source: {
        kind: "plugin",
        pluginId: "official/weather",
        origin: { kind: "official" },
      },
      availability: "available",
    });
    const user = userEvent.setup();
    renderDialog(createTestClient(createFixtureHandlers(state)));

    await user.click(screen.getByRole("button", { name: "Skills" }));
    await user.click(
      await screen.findByRole("button", {
        name: "weather · Official · View source plugin details",
      }),
    );

    expect(
      await screen.findByText("official/weather · 1.2.0 · skill"),
    ).toBeInTheDocument();
    expect(useUiStore.getState().settingsCategory).toBe("plugins");
  });
});

/** A plugin whose required endpoint is unset, so typing into it leaves unsaved configuration. */
function addIncompleteWeatherPlugin(state: FixtureState): void {
  state.installedPlugins.push({
    id: "official/weather",
    namespace: "official",
    name: "weather",
    displayName: "weather",
    version: "1.2.0",
    description: "Weather plugin",
    homepage: null,
    license: null,
    origin: { kind: "official" },
    kind: "agent",
    agentDisplayName: "weather",
    logo: null,
    installationValidity: { validity: "valid" },
    configuration: { state: "available", completeness: "incomplete" },
    runtime: "stopped",
  });
  state.pluginConfigurations.set("official/weather", {
    pluginId: "official/weather",
    schemaVersion: 1,
    revision: 0n,
    declarationFingerprint: "declaration-1",
    settings: [
      {
        declaration: {
          id: "endpoint",
          title: "Endpoint",
          description: "Service URL",
          type: "string",
          required: true,
          order: null,
          default: null,
        },
        storedValue: null,
        effectiveValue: null,
        redacted: false,
        source: "absent",
        valueErrorCode: null,
      },
    ],
    summary: { state: "available", completeness: "incomplete" },
  });
}

/** Opens the weather plugin's configuration and types into it without saving. */
async function editWeatherConfiguration(
  user: ReturnType<typeof userEvent.setup>,
): Promise<void> {
  await user.click(screen.getByRole("button", { name: "Plugins" }));
  await user.click(
    await screen.findByRole("button", { name: /Manage plugins/ }),
  );
  await user.click(await screen.findByRole("button", { name: "Configure" }));
  await user.type(await screen.findByLabelText("Endpoint"), "https://api");
}

/** Renders the real settings dialog with shared client, query, chat, i18n, and platform providers. */
function renderDialog(
  client: ContractsClient,
  platform: PlatformAdapter = createStubPlatform(),
  extraContent?: ReactNode,
) {
  const queryClient = createTestQueryClient();
  const AppProviders = createHookWrapper(
    client,
    queryClient,
    createChatStore(client.session),
  );

  function Wrapper({ children }: { children: ReactNode }) {
    return (
      <PlatformProvider adapter={platform}>
        <AppProviders>{children}</AppProviders>
      </PlatformProvider>
    );
  }

  return {
    ...render(
      <>
        {extraContent}
        <SettingsDialog />
      </>,
      { wrapper: Wrapper },
    ),
    queryClient,
  };
}
it("reveals the first result after scrolling and restores the browsing position on clear", async () => {
  const user = userEvent.setup();
  useUiStore.setState({ settingsOpen: true, settingsCategory: "skills" });
  const state = createFixtureState();
  state.skills = Array.from({ length: 30 }, (_, i) => ({
    id: String(i),
    name: "tool" + i,
    namespace: "local",
    description: "",
    source: { kind: "local" as const },
    availability: "available" as const,
  }));
  renderDialog(createTestClient(createFixtureHandlers(state)));
  const list = await screen.findByRole("list", { name: "Skills" });
  const viewport = list.closest<HTMLElement>(
    '[data-slot="scroll-area-viewport"]',
  )!;
  await screen.findByText("tool0");
  viewport.scrollTop = 310;
  viewport.dispatchEvent(new Event("scroll"));
  await user.type(screen.getByRole("textbox"), "tool2");
  expect(viewport.scrollTop).toBe(0);
  await user.click(
    screen.getByRole("button", { name: /Clear search|清除搜索/ }),
  );
  expect(viewport.scrollTop).toBe(310);
});

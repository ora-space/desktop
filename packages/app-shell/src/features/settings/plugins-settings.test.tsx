import { useState } from "react";
import { useWorkflowEditorStore } from "../workflow-editor/workflow-editor-store";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import {
  onlineManager,
  QueryClient,
  QueryClientProvider,
} from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import { RemoteContractError } from "@ora/contracts";
import type {
  AvailablePlugin,
  ContractsClient,
  InstallOutcome,
  InstalledPlugin,
  PackInstallationStatus,
  PluginLogo,
  PluginConfigurationDetails,
  Skill,
} from "@ora/contracts";
import { toast } from "@ora/ui";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { ContractsClientContext } from "../../contracts-client-context";
import { PlatformProvider, type PlatformAdapter } from "../../platform";
import { createStubPlatform } from "../../test/stub-platform";
import { usePluginOperationStore } from "../../state/stores/plugin-operation-store";
import { useMarketplaceSyncStore } from "../../state/stores/marketplace-sync-store";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import { createSkillMemory, skillHandlers } from "../../test/memory/skills";
import { PluginOperationEventBridge } from "./plugin-operation-event-bridge";
import { PluginsSettings } from "./plugins-settings";
import { PackUninstallConfirm } from "./pack-uninstall-confirm";
import { useUiStore } from "../../state/stores/ui-store";
import { useAvailablePlugins } from "../../state/hooks/use-available-plugins";
import { useInstalledPlugins } from "../../state/hooks/use-installed-plugins";
import { pluginKeys } from "../../state/data/plugins";
import { usePluginLogLevel } from "../../state/hooks/use-plugin-log-level";

function OtherPluginLogProtection() {
  const { state } = usePluginLogLevel("official/other");
  return (
    <output data-testid="other-log-protection">
      {state ? (state.readOnlyPath ?? "writable") : "loading"}
    </output>
  );
}

it.each([false, true])(
  "refreshes shared log protection after pack removal (partial failure: %s)",
  async (partialFailure) => {
    const { state, handlers, client } = clientWithPack();
    seedInstalledPack(state, [
      {
        memberId: CORE_MEMBER_ID,
        versionAtInstall: "1.0.0",
        ownership: "managed_by_pack",
        state: { state: "expected_and_present" },
      },
    ]);
    let protectedFile = true;
    handlers.getPluginLogLevel = async ({ pluginId }) => ({
      pluginId,
      level: "debug",
      configured: true,
      readOnlyPath: protectedFile ? "plugins/log-levels.json" : null,
    });
    const original = handlers.uninstallPack!;
    handlers.uninstallPack = async (request, options) => {
      protectedFile = false;
      if (partialFailure)
        return {
          packId: request.packId,
          removedMemberIds: [],
          preservedMembers: [],
          alreadyMissingMemberIds: [],
          hookDeinitReports: [],
          hookConfigurationRetainedMemberIds: [],
          failed: {
            memberId: CORE_MEMBER_ID,
            errorCode: "plugin_uninstall_directory_occupied",
          },
        };
      return original(request, options);
    };
    renderSettings(client, createStubPlatform(), <OtherPluginLogProtection />);
    await waitFor(() =>
      expect(screen.getByTestId("other-log-protection")).toHaveTextContent(
        "plugins/log-levels.json",
      ),
    );
    const user = userEvent.setup();
    await user.click(
      await screen.findByRole("button", { name: /卸载集合包|Uninstall pack/ }),
    );
    const dialog = await screen.findByRole("alertdialog");
    await user.click(
      await within(dialog).findByRole("button", { name: /确认卸载|Uninstall/ }),
    );
    await waitFor(() =>
      expect(screen.getByTestId("other-log-protection")).toHaveTextContent(
        "writable",
      ),
    );
  },
);

/** Plugin-only state; tests opt into other domains when their behavior needs them. */
function createFixtureState() {
  return createPluginMemory();
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    ...pluginHandlers(state),
    getWorkflowAssetImpact: async () => ({ runs: [], unreadable: 0 }),
  };
}

/** Workflow imports explicitly compose the graph and Skill catalogs their report reads. */
function clientWithWorkflowPackage() {
  const { state: plugins } = clientWithWeather();
  const state = {
    ...plugins,
    workflows: createWorkflowMemory(),
    skills: createSkillMemory(),
  };
  const handlers: TestHandlers = {
    ...createFixtureHandlers(state),
    ...workflowHandlers(state.workflows),
    ...skillHandlers(state.skills),
  };
  return { state, handlers, client: createTestClient(handlers) };
}

/** One Agent node bound to the given Skills and MCPs, shaped like an exported graph envelope. */
function agentGraph(bindings: { skills?: string[]; mcps?: string[] } = {}) {
  return JSON.stringify({
    viewport: { x: 0, y: 0, zoom: 1 },
    nodes: [
      {
        id: "agent-1",
        type: "workflow",
        position: { x: 0, y: 0 },
        data: {
          kind: "agent",
          title: "编写发布说明",
          agentConfig: {
            skills: (bindings.skills ?? []).map((skillId) => ({
              skillId,
              enabled: true,
            })),
            mcps: (bindings.mcps ?? []).map((mcpId) => ({
              mcpId,
              enabled: true,
            })),
          },
        },
      },
    ],
    edges: [],
    annotations: [],
    globalVariables: [],
  });
}

/** Seeds one workflow the import created, so its report can read the graph back by id. */
function seedImportedWorkflow(
  state: ReturnType<typeof clientWithWorkflowPackage>["state"],
  workflowId: string,
  name: string,
  graph: string,
  publishedGraph?: string,
  sourcePluginId: string | null = null,
) {
  const published =
    publishedGraph === undefined
      ? []
      : [
          {
            id: `${workflowId}-v1`,
            workflowId,
            version: "1.0.0",
            graph: publishedGraph,
            createdAt: 1n,
            updatedAt: null,
          },
        ];
  state.workflows.workflows.push({
    workflow: {
      id: workflowId,
      namespace: "local",
      name,
      publishedSnapshotId: published[0]?.id ?? null,
      createdAt: 1n,
      updatedAt: 2n,
    },
    draft: {
      id: `${workflowId}-draft`,
      workflowId,
      version: "draft",
      graph,
      createdAt: 1n,
      updatedAt: 2n,
    },
    published,
    sourcePluginId,
  });
}

// Keep this test worker responsible for initializing the instance used by useTranslation.
void appI18n;

/** Skill configuration keeps hidden scalars untouched until the user explicitly edits or clears them. */
it("preserves and explicitly clears secret Skill fields with a restart reminder", async () => {
  const user = userEvent.setup();
  const state = createFixtureState();
  state.installedPlugins = [
    {
      ...weatherInstalled(),
      kind: "skill",
      configuration: { state: "available", completeness: "complete" },
    },
  ];
  state.pluginConfigurations.set("official/weather", {
    pluginId: "official/weather",
    schemaVersion: 1,
    revision: 1n,
    declarationFingerprint: "skill-config",
    settings: [
      {
        declaration: {
          id: "token",
          title: "Token",
          description: "Credential",
          type: "string",
          required: false,
          order: null,
          default: null,
        },
        storedValue: null,
        effectiveValue: null,
        redacted: true,
        source: "stored",
        valueErrorCode: null,
      },
      {
        declaration: {
          id: "count",
          title: "Count",
          description: "Private number",
          type: "number",
          required: false,
          order: null,
          default: null,
        },
        storedValue: null,
        effectiveValue: null,
        redacted: true,
        source: "default",
        valueErrorCode: null,
      },
      {
        declaration: {
          id: "flag",
          title: "Flag",
          description: "Private flag",
          type: "boolean",
          required: false,
          order: null,
          default: null,
        },
        storedValue: null,
        effectiveValue: null,
        redacted: true,
        source: "stored",
        valueErrorCode: null,
      },
    ],
    summary: { state: "available", completeness: "complete" },
  });
  const handlers = createFixtureHandlers(state);
  const save = vi.fn(handlers.savePluginConfiguration!);
  renderSettings(
    createTestClient({ ...handlers, savePluginConfiguration: save }),
  );
  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /配置|Configure/ }),
  );
  expect(
    await screen.findByText(/重启 Ora Desktop|Restart Ora Desktop/),
  ).toBeInTheDocument();
  expect(screen.getByLabelText("Token")).toHaveAttribute("type", "password");
  expect(screen.getByLabelText("Count")).toHaveAttribute("type", "password");
  expect(screen.getByLabelText("Flag")).toHaveValue("unset");
  await user.type(screen.getByLabelText("Count"), "12");
  await user.click(screen.getByRole("button", { name: /保存|Save/ }));
  await waitFor(() => expect(save).toHaveBeenCalledTimes(1));
  expect(save.mock.calls[0]?.[0]).toMatchObject({
    values: { count: 12 },
    preserveSettingIds: ["token", "flag"],
  });
  await screen.findByText(/已保存|Saved/);
  expect(screen.getByLabelText("Count")).toHaveValue("");
  expect(
    (await save.mock.results[0]!.value).configuration.settings.every(
      (field: PluginConfigurationDetails["settings"][number]) =>
        field.storedValue === null &&
        field.effectiveValue === null &&
        field.declaration.default === null,
    ),
  ).toBe(true);
  await user.selectOptions(screen.getByLabelText("Flag"), "false");
  await user.click(
    screen.getAllByRole("button", { name: /重置此项|Reset field/ })[0]!,
  );
  await user.click(screen.getByRole("button", { name: /保存|Save/ }));
  await waitFor(() => expect(save).toHaveBeenCalledTimes(2));
  expect(save.mock.calls[1]?.[0]).toMatchObject({
    values: { flag: false },
    preserveSettingIds: ["count"],
  });
});

afterEach(() => {
  act(() => usePluginOperationStore.setState({ activities: {} }));
  act(() =>
    useMarketplaceSyncStore.setState({
      hostRefreshing: false,
      userSyncing: false,
    }),
  );
  act(() => useUiStore.setState({ pluginSettingsRequest: null }));
});

/** Renders plugin settings with isolated query, contracts-client, and platform state. */
function renderSettings(
  client: ContractsClient,
  platform: PlatformAdapter = createStubPlatform(),
  extra?: React.ReactNode,
) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const tree = (active: boolean) => (
    <QueryClientProvider client={queryClient}>
      <ContractsClientContext.Provider value={client}>
        <PlatformProvider adapter={platform}>
          <AppI18nProvider>
            <PluginOperationEventBridge />
            <PluginsSettings active={active} />
            {extra}
          </AppI18nProvider>
        </PlatformProvider>
      </ContractsClientContext.Provider>
    </QueryClientProvider>
  );
  const result = render(tree(true));
  return {
    ...result,
    queryClient,
    setActive: (active: boolean) => result.rerender(tree(active)),
  };
}

/** Opens "Manage plugins" from the marketplace. */
async function openManagePlugins(user: ReturnType<typeof userEvent.setup>) {
  await user.click(
    await screen.findByRole("tab", { name: /已安装|Installed/ }),
  );
}

/** A file picker that answers with the workflow package a test is importing. */
function platformPickingWorkflowPackage(): PlatformAdapter {
  const platform = createStubPlatform();
  platform.selectPath = vi
    .fn()
    .mockResolvedValue("C:/downloads/workflows.orax");
  return platform;
}

/** Drives one package through the manager's import entry and returns its result report. */
async function openImportReport(user: ReturnType<typeof userEvent.setup>) {
  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /导入插件|Import plugin/ }),
  );
  return await screen.findByRole("dialog");
}

/** The host-local asset URL the backend hands out for a validated registry icon. */
const WEATHER_LOGO: PluginLogo = {
  variant: "universal",
  url: "ora-plugin://localhost/logo/official/weather/universal.svg",
};

function clientWithWeather(logo: PluginLogo | null = null) {
  const state = createFixtureState();
  // This file exercises install/import flows in isolation from the seeded agent
  // packages, so installed-plugin assertions can count exactly the fixture under test.
  state.installedPlugins = [];
  state.availablePlugins.push({
    id: "official/weather",
    name: "weather",
    title: "Weather",
    kind: "agent",
    namespace: "official",
    sourceUrl: "https://github.com/ora-space/marketplace",
    origin: { kind: "official" },
    version: "1.2.0",
    description: "Weather plugin",
    logo,
    updateStatus: "not_installed",
    compatibility: "compatible",
  });
  const handlers = createFixtureHandlers(state);
  return { state, handlers, client: createTestClient(handlers) };
}

/** A mock installed entry so import tests can assert the committed package shape. */
function weatherInstalled(): InstalledPlugin {
  return {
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
    configuration: { state: "not_declared" },
    runtime: "stopped",
  };
}

const HOOK_ID = "official/rtk-ai.rtk";

/** An installed Hook package whose descriptor the manager row renders. */
function hookInstalled(version = "0.1.0"): InstalledPlugin {
  return {
    id: HOOK_ID,
    namespace: "official",
    name: "rtk-ai.rtk",
    displayName: "rtk-ai.rtk",
    version,
    description: "RTK command rewrite hook",
    homepage: null,
    license: null,
    origin: { kind: "official" },
    kind: "hook",
    executable: "assets/rtk.exe",
    supportedAgents: ["claude-code", "codex"],
    target: "x86_64-pc-windows-msvc",
    logo: null,
    installationValidity: { validity: "valid" },
    configuration: { state: "not_declared" },
    runtime: "stopped",
  };
}

/** One marketplace listing for the Hook, with nothing installed yet. */
function clientWithHook(availableVersion = "0.1.0") {
  const state = createFixtureState();
  state.installedPlugins = [];
  state.availablePlugins.push({
    id: HOOK_ID,
    name: "rtk-ai.rtk",
    title: "RTK",
    kind: "hook",
    namespace: "official",
    sourceUrl: "https://github.com/ora-space/marketplace",
    origin: { kind: "official" },
    version: availableVersion,
    description: "RTK command rewrite hook",
    logo: null,
    updateStatus: "not_installed",
    compatibility: "compatible",
  });
  const handlers = createFixtureHandlers(state);
  return { state, handlers, client: createTestClient(handlers) };
}

/** One installed Hook and nothing else, so manager assertions count exactly that package. */
function clientWithInstalledHook(version = "0.1.0") {
  const state = createFixtureState();
  state.installedPlugins = [hookInstalled(version)];
  const handlers = createFixtureHandlers(state);
  return { state, handlers, client: createTestClient(handlers) };
}

const PACK_ID = "official/ora-space.python-extension-pack";
const CORE_MEMBER_ID = "official/ora-space.python-core";
const LINT_MEMBER_ID = "official/ora-space.python-lint";

/** A package-shaped skill member used by the Pack memory adapter. */
function packMember(id: string, version = "1.0.0"): InstalledPlugin {
  return {
    id,
    namespace: "official",
    name: id.slice(id.indexOf("/") + 1),
    displayName: id.slice(id.indexOf("/") + 1),
    version,
    description: "Pack member",
    homepage: null,
    license: null,
    origin: { kind: "official" },
    kind: "skill",
    logo: null,
    installationValidity: { validity: "valid" },
    configuration: { state: "not_declared" },
    runtime: "stopped",
  };
}

/** Creates one Pack listing whose installable members are explicit test state. */
function clientWithPack() {
  const state = createFixtureState();
  state.installedPlugins = [];
  state.availablePlugins.push({
    id: PACK_ID,
    name: "ora-space.python-extension-pack",
    title: "Python Extension Pack",
    kind: "pack",
    namespace: "official",
    sourceUrl: "https://github.com/ora-space/marketplace",
    origin: { kind: "official" },
    version: "1.0.0",
    description: "Python development tools",
    logo: null,
    packMembers: ["ora-space.python-core"],
    updateStatus: "not_installed",
    compatibility: "compatible",
  });
  state.packMemberPlugins.set(PACK_ID, [packMember(CORE_MEMBER_ID)]);
  const handlers = createFixtureHandlers(state);
  return { state, handlers, client: createTestClient(handlers) };
}

/** Seeds one visible Pack journal plus the plan presented by its uninstall dialog. */
function seedInstalledPack(
  state: FixtureState,
  members: PackInstallationStatus["members"],
) {
  state.packInstallations = [
    {
      packId: PACK_ID,
      sourceUrl: "https://github.com/ora-space/marketplace",
      members,
    },
  ];
  state.packUninstallPlans.set(PACK_ID, {
    remove: members
      .filter((member) => member.ownership === "managed_by_pack")
      .map((member) => member.memberId),
    preserve: members
      .filter((member) => member.ownership === "pre_existing")
      .map((member) => ({
        memberId: member.memberId,
        reason: "pre_existing" as const,
        state: member.state,
      })),
    alreadyMissing: [],
    hooks: [],
  });
}

/** Seeds one installed plugin and its smallest editable declaration. */
function clientWithPluginConfiguration(unavailable = false) {
  const state = createFixtureState();
  state.installedPlugins.push({
    ...weatherInstalled(),
    configuration: unavailable
      ? { state: "unavailable", errorCode: "configuration_load_failed" }
      : { state: "available", completeness: "incomplete" },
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
    summary: unavailable
      ? { state: "unavailable", errorCode: "configuration_load_failed" }
      : { state: "available", completeness: "incomplete" },
  });
  return { state, client: createTestClient(createFixtureHandlers(state)) };
}

it("distinguishes failed marketplace and directory reads from empty lists", async () => {
  const user = userEvent.setup();
  const { handlers } = clientWithWeather();
  const unavailable = async () => {
    throw new Error("offline");
  };
  renderSettings(
    createTestClient({
      ...handlers,
      listAvailablePlugins: unavailable,
      listInstalledPlugins: unavailable,
    }),
  );
  expect(await screen.findByText("无法加载插件市场。")).toBeVisible();
  expect(screen.queryByText("没有匹配的插件。")).toBeNull();
  await openManagePlugins(user);
  expect(await screen.findByText("无法获取安装状态")).toBeVisible();
  expect(screen.queryByText("尚未安装任何插件。")).toBeNull();
});

it("reports scan failure even if the cached directory still loads", async () => {
  const user = userEvent.setup();
  const { handlers } = clientWithWeather();
  const failure = vi
    .spyOn(toast, "error")
    .mockClear()
    .mockImplementation(() => "toast");
  let rejectScan!: () => void;
  const scan = new Promise<never>((_, reject) => {
    rejectScan = () => reject(new Error("scan failed"));
  });
  renderSettings(
    createTestClient({
      ...handlers,
      scanPlugins: () => scan,
    }),
  );
  await openManagePlugins(user);
  const scanButton = await screen.findByRole("button", {
    name: "扫描已安装插件",
  });
  expect(scanButton).toHaveTextContent("扫描");
  await user.click(scanButton);
  await user.click(screen.getByRole("tab", { name: "插件市场" }));
  rejectScan();
  await waitFor(() =>
    expect(failure.mock.calls[0]?.[0]).toBe("扫描已安装插件失败。"),
  );
});

it("keeps the workflow report after leaving a detail page mid-install", async () => {
  const user = userEvent.setup();
  const { handlers, state } = clientWithWorkflowPackage();
  state.installedWorkflows = [
    {
      state: "skipped_conflict",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/1.0.0.json",
      name: "发布流程",
      knownConflict: false,
    },
  ];
  let finish!: () => void;
  const pending = new Promise<void>((resolve) => {
    finish = resolve;
  });
  renderSettings(
    createTestClient({
      ...handlers,
      installPlugin: async (request, options) => {
        await pending;
        return handlers.installPlugin!(request, options);
      },
    }),
  );
  await user.click(await screen.findByText("Weather"));
  await user.click(await screen.findByRole("button", { name: "安装" }));
  await user.click(screen.getByRole("button", { name: "插件市场" }));
  expect(await screen.findByText("Weather plugin")).toBeVisible();
  await act(async () => finish());
  expect(await screen.findByRole("dialog")).toHaveTextContent("发布流程");
});

it("queues reports in completion order when two detail installs overlap", async () => {
  const user = userEvent.setup();
  const { handlers, state } = clientWithWorkflowPackage();
  const weather = state.availablePlugins.find(
    (plugin) => plugin.id === "official/weather",
  )!;
  state.availablePlugins.push({
    ...weather,
    id: "official/rain",
    name: "rain",
    title: "Rain",
  });
  const finish = new Map<string, () => void>();
  const { setActive } = renderSettings(
    createTestClient({
      ...handlers,
      installPlugin: async (request, options) => {
        await new Promise<void>((resolve) =>
          finish.set(request.pluginId, resolve),
        );
        const response = await handlers.installPlugin!(request, options);
        return {
          ...response,
          workflows: [
            {
              state: "skipped_conflict" as const,
              pluginId: request.pluginId,
              sourceFile: "assets/workflows/1.0.0.json",
              name:
                request.pluginId === "official/rain" ? "降雨流程" : "天气流程",
              knownConflict: false,
            },
          ],
        };
      },
    }),
  );
  for (const title of ["Weather", "Rain"]) {
    await user.click(await screen.findByText(title));
    await user.click(await screen.findByRole("button", { name: "安装" }));
    await user.click(screen.getByRole("button", { name: "插件市场" }));
  }
  await act(async () => finish.get("official/rain")!());
  expect(await screen.findByRole("dialog")).toHaveTextContent("降雨流程");
  await act(async () => finish.get("official/weather")!());
  await waitFor(() =>
    expect(
      usePluginOperationStore.getState().activities["official/weather"]?.state,
    ).toBe("install_completed"),
  );
  expect(screen.getByRole("dialog")).toHaveTextContent("降雨流程");
  await user.click(within(screen.getByRole("dialog")).getByText("关闭"));
  setActive(false);
  expect(screen.queryByRole("dialog")).toBeNull();
  setActive(true);
  expect(await screen.findByRole("dialog")).toHaveTextContent("天气流程");
});

it("locks the submitted data choice while uninstall is in progress", async () => {
  const user = userEvent.setup();
  const { handlers, state } = clientWithWeather();
  state.installedPlugins.push(weatherInstalled());
  let finish!: () => void;
  const pending = new Promise<void>((resolve) => {
    finish = resolve;
  });
  renderSettings(
    createTestClient({
      ...handlers,
      uninstallPlugin: async (request, options) => {
        await pending;
        return handlers.uninstallPlugin!(request, options);
      },
    }),
  );
  await user.click(await screen.findByText("Weather"));
  await user.click(await screen.findByRole("button", { name: "卸载" }));
  const dialog = within(await screen.findByRole("alertdialog"));
  const checkbox = dialog.getByRole("checkbox");
  await user.click(checkbox);
  await user.click(dialog.getByRole("button", { name: "卸载" }));
  try {
    expect(checkbox).toBeDisabled();
    await user.keyboard("{Escape}");
    expect(screen.getByRole("alertdialog")).toBeVisible();
  } finally {
    await act(async () => finish());
    await screen.findByRole("button", { name: "安装" });
  }
});

/** The browse grid is driven entirely by the backend registry index. */
it("renders marketplace plugins from the registry index", async () => {
  const { client } = clientWithWeather();
  renderSettings(client);

  expect(await screen.findByText("Weather")).toBeInTheDocument();
  const header = screen.getByRole("banner");
  expect(header).toHaveClass("shrink-0");
  expect(header).toContainElement(
    screen.getByRole("textbox", { name: /搜索插件|Search plugins/ }),
  );
  expect(header).not.toContainElement(screen.getByText("Weather"));
  expect(screen.getByText("Weather plugin")).toBeInTheDocument();
  const installButton = screen.getByRole("button", { name: /安装|Install/ });
  expect(
    installButton.querySelector(".tabler-icon-download"),
  ).toBeInTheDocument();
  expect(installButton).toHaveClass("border-border");
  expect(
    screen.getByRole("button", {
      name: /查看 Weather 的 README|View Weather README/,
    }),
  ).toHaveClass("items-center");
});

it("labels each marketplace card with its source and tells a fork apart", async () => {
  const state = createFixtureState();
  state.installedPlugins = [];
  const listing = {
    name: "weather",
    title: "Weather",
    kind: "agent",
    version: "1.2.0",
    description: "Weather plugin",
    logo: null,
    updateStatus: "not_installed",
    compatibility: "compatible",
  } as const;
  state.availablePlugins.push(
    {
      ...listing,
      id: "official/weather",
      namespace: "official",
      sourceUrl: "https://github.com/ora-space/marketplace",
      origin: { kind: "official" },
    },
    {
      ...listing,
      id: "marketplace.1a2b3c4d/weather",
      namespace: "marketplace.1a2b3c4d",
      sourceUrl: "https://github.com/obsismc/marketplace",
      // The host computes the label against every recorded source.
      origin: {
        kind: "marketplace",
        sourceUrl: "https://github.com/obsismc/marketplace",
        label: "obsismc/marketplace",
      },
    },
  );
  renderSettings(createTestClient(createFixtureHandlers(state)));

  const cards = await screen.findAllByRole("button", {
    name: /查看 Weather 的 README|View Weather README/,
  });
  expect(
    cards.map(
      (card) => card.querySelector("[data-slot=origin-tag]")?.textContent,
    ),
  ).toEqual([
    expect.stringMatching(/^(官方|Official)$/),
    "obsismc/marketplace",
  ]);
  // The origin also describes the card button, so a screen reader tells the two
  // same-named cards apart by source rather than hearing one identical name.
  expect(
    cards.map((card) => {
      const id = card.getAttribute("aria-describedby");
      return id === null ? null : document.getElementById(id)?.textContent;
    }),
  ).toEqual([
    expect.stringMatching(/^(官方|Official)$/),
    "obsismc/marketplace",
  ]);
  // The digest-suffixed namespace is identity only and never reaches the card.
  expect(screen.queryByText(/1a2b3c4d/)).not.toBeInTheDocument();
});

/** Installing goes through the backend and refreshes the installed surface. */
it("adopts a deep-linked marketplace search once", async () => {
  const { client } = clientWithWeather();
  act(() =>
    useUiStore
      .getState()
      .openPluginSettings({ kind: "marketplaceSearch", query: "weather" }),
  );
  renderSettings(client);

  expect(await screen.findByText("Weather")).toBeInTheDocument();
  expect(
    screen.getByRole("textbox", { name: /搜索插件|Search plugins/ }),
  ).toHaveValue("weather");
  expect(useUiStore.getState().pluginSettingsRequest).toBeNull();
  act(() => useUiStore.setState({ settingsOpen: false }));
});

it("opens a deep-linked plugin configuration inside plugin management", async () => {
  const user = userEvent.setup();
  const state = createFixtureState();
  state.installedPlugins.push({
    ...weatherInstalled(),
    configuration: { state: "available", completeness: "incomplete" },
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
          order: 1n,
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
  act(() =>
    useUiStore.getState().openPluginSettings({
      kind: "configure",
      pluginId: "official/weather",
      displayName: "weather",
    }),
  );
  renderSettings(createTestClient(createFixtureHandlers(state)));

  expect(await screen.findByLabelText(/Endpoint/)).toBeInTheDocument();
  expect(useUiStore.getState().pluginSettingsRequest).toBeNull();

  // Leaving the editor returns to plugin management, not the marketplace grid.
  await user.click(screen.getByRole("button", { name: /已安装|Installed/ }));
  expect(
    await screen.findByRole("button", { name: /配置|Configure/ }),
  ).toBeInTheDocument();
  act(() => useUiStore.setState({ settingsOpen: false }));
});

it("installs a marketplace plugin through the backend", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: /安装|Install/ }));

  await waitFor(() => expect(state.installedPlugins).toHaveLength(1));
  expect(state.installedPlugins[0]).toMatchObject({
    id: "official/weather",
    namespace: "official",
    name: "weather",
    displayName: "weather",
    version: "1.2.0",
  });
  const installedButton = await screen.findByRole("button", {
    name: /已安装|Installed/,
  });
  expect(installedButton).not.toHaveClass("border-border");
  const completed = installedButton.querySelector(
    '[data-slot="plugin-install-complete"]',
  );
  expect(completed).toHaveClass("size-6");
  expect(completed).toHaveAttribute("data-animated", "true");
  expect(completed?.querySelector(".tabler-icon-check")).toHaveClass(
    "zoom-in-0",
  );
});

/** A fresh Pack install refreshes its journal projection without faking an installed Pack. */
it("shows a fresh Pack installation immediately without creating an InstalledPlugin", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithPack();
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: /安装|Install/ }));

  expect(
    await screen.findByRole("heading", {
      name: /已安装集合包|Installed packs/,
    }),
  ).toBeInTheDocument();
  expect(await screen.findByRole("img", { name: "已安装" })).toBeVisible();
  expect(screen.queryByRole("button", { name: "安装" })).toBeNull();
  expect(state.packInstallations).toHaveLength(1);
  expect(
    usePluginOperationStore.getState().activities[PACK_ID],
  ).toBeUndefined();
  expect(state.installedPlugins.map((plugin) => plugin.id)).toEqual([
    CORE_MEMBER_ID,
  ]);
  expect(state.installedPlugins.some((plugin) => plugin.id === PACK_ID)).toBe(
    false,
  );
});

it("keeps independently upgraded members installed without asking for repair", async () => {
  const { state, client } = clientWithPack();
  seedInstalledPack(state, [
    {
      memberId: CORE_MEMBER_ID,
      versionAtInstall: "1.0.0",
      ownership: "managed_by_pack",
      state: { state: "version_changed", currentVersion: "2.0.0" },
    },
  ]);
  renderSettings(client);
  expect(await screen.findByRole("img", { name: "已安装" })).toBeVisible();
});

it("allows repair of a pack with an empty journal", async () => {
  const { state, client } = clientWithPack();
  seedInstalledPack(state, []);
  renderSettings(client);
  await screen.findByRole("img", { name: "集合包成员需要检查" });
  expect(screen.getByRole("button", { name: "重新安装集合包" })).toBeEnabled();
});

it("ignores a pack record from another source", async () => {
  const { state, client } = clientWithPack();
  seedInstalledPack(state, []);
  state.packInstallations[0]!.sourceUrl = "https://github.com/example/other";
  renderSettings(client);
  expect(await screen.findByRole("button", { name: "安装" })).toBeEnabled();
});

it("retries the pack query after a journal failure without installing", async () => {
  const { handlers } = clientWithPack();
  const user = userEvent.setup();
  const list = vi
    .fn(handlers.listPackInstallations!)
    .mockRejectedValueOnce(new Error("journal unavailable"));
  renderSettings(
    createTestClient({ ...handlers, listPackInstallations: list }),
  );
  await screen.findByText("无法加载已安装集合包。");
  await user.click(await screen.findByRole("button", { name: "重试" }));
  expect(await screen.findByRole("button", { name: "安装" })).toBeEnabled();
  expect(list).toHaveBeenCalledTimes(2);
});

it("restores a recorded pack on reopening settings and offers reinstall from its detail page", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithPack();
  state.pluginReadmes.set(PACK_ID, "# Python Extension Pack");
  const view = renderSettings(client);
  await user.click(await screen.findByRole("button", { name: "安装" }));
  await screen.findByRole("img", { name: "已安装" });
  view.unmount();
  renderSettings(client);
  expect(await screen.findByRole("img", { name: "已安装" })).toBeVisible();
  await user.click(screen.getByText("Python development tools"));
  expect(await screen.findByText("已安装")).toBeVisible();
  expect(screen.queryByRole("button", { name: "安装" })).toBeNull();
  state.packMemberPlugins.get(PACK_ID)?.push(packMember(LINT_MEMBER_ID));
  await user.click(screen.getByRole("button", { name: "重新安装集合包" }));
  await waitFor(() =>
    expect(state.packInstallations[0]?.members).toHaveLength(2),
  );
  await screen.findByRole("img", { name: "已安装" });
});

it("withholds install while the installed directory is loading or unavailable", async () => {
  const { handlers } = clientWithWeather();
  let fail!: () => void;
  const pending = new Promise<never>((_, reject) => {
    fail = () => reject(new Error("directory unavailable"));
  });
  renderSettings(
    createTestClient({ ...handlers, listInstalledPlugins: () => pending }),
  );
  await screen.findByRole("img", { name: "正在检查安装状态" });
  expect(screen.queryByRole("button", { name: "安装" })).toBeNull();
  fail();
  await screen.findByRole("img", { name: "无法获取安装状态" });
  expect(screen.queryByRole("button", { name: "安装" })).toBeNull();
});

it("does not offer a fresh download when pack refresh fails after installation", async () => {
  const user = userEvent.setup();
  const { handlers, state } = clientWithPack();
  const list = handlers.listPackInstallations!;
  let calls = 0;
  let release!: () => void;
  const pending = new Promise<void>((resolve) => {
    release = resolve;
  });
  renderSettings(
    createTestClient({
      ...handlers,
      listPackInstallations: async (request, options) => {
        if (state.packInstallations.length) {
          if (++calls === 1) throw new Error("journal unavailable");
          await pending;
        }
        return list(request, options);
      },
    }),
  );
  await user.click(await screen.findByRole("button", { name: "安装" }));
  await screen.findByRole("img", { name: "无法获取安装状态" });
  expect(state.packInstallations).toHaveLength(1);
  expect(screen.queryByRole("button", { name: "安装" })).toBeNull();
  const retry = screen.getByRole("button", { name: "重试" });
  const before = calls;
  await user.dblClick(retry);
  expect(calls).toBe(before + 1);
  await act(async () => release());
  await screen.findByRole("img", { name: "已安装" });
});

it.each(["{Enter}", " "])(
  "activates card install and reinstall with %s without opening details",
  async (key) => {
    const user = userEvent.setup();
    const { state, client, handlers } = clientWithPack();
    const requests = vi.spyOn(handlers, "installPlugin");
    // The registry declares both members. Only the general member applies on this host.
    state.availablePlugins.find(
      (plugin) => plugin.id === PACK_ID,
    )!.packMembers = ["ora-space.python-core", "ora-space.agent-only"];
    renderSettings(client);
    const install = await screen.findByRole("button", { name: "安装" });
    install.focus();
    await user.keyboard(key);
    expect(await screen.findByRole("img", { name: "已安装" })).toBeVisible();
    expect(screen.getByText("Python development tools")).toBeVisible();
    const reinstall = screen.getByRole("button", { name: "重新安装集合包" });
    reinstall.focus();
    await user.keyboard(key);
    await waitFor(() => expect(requests).toHaveBeenCalledTimes(2));
    expect(await screen.findByRole("img", { name: "已安装" })).toBeVisible();
    expect(screen.getByText("Python development tools")).toBeVisible();
  },
);

it("retries the journal without a marketplace card when its source is disabled", async () => {
  const { state, handlers } = clientWithPack();
  seedInstalledPack(state, []);
  state.availablePlugins = [];
  const list = vi
    .fn(handlers.listPackInstallations!)
    .mockRejectedValueOnce(new Error("journal unavailable"));
  renderSettings(
    createTestClient({ ...handlers, listPackInstallations: list }),
  );
  await userEvent
    .setup()
    .click(await screen.findByRole("button", { name: "重试加载集合包" }));
  expect(
    await screen.findByRole("heading", { name: "已安装集合包" }),
  ).toBeVisible();
  expect(list).toHaveBeenCalledTimes(2);
});

it.each([
  ["card", false],
  ["detail", false],
  ["card", true],
  ["detail", true],
] as const)(
  "tops up a pack from its %s using install and clears the update after refresh (market failure: %s)",
  async (surface, failRefresh) => {
    const user = userEvent.setup();
    const { state, handlers } = clientWithPack();
    seedInstalledPack(state, [
      {
        memberId: CORE_MEMBER_ID,
        versionAtInstall: "1.0.0",
        ownership: "managed_by_pack",
        state: { state: "expected_and_present" },
      },
    ]);
    state.installedPlugins = [packMember(CORE_MEMBER_ID)];
    state.packMemberPlugins.set(PACK_ID, [
      packMember(CORE_MEMBER_ID),
      packMember(LINT_MEMBER_ID),
    ]);
    const install = vi.spyOn(handlers, "installPlugin");
    const update = vi.spyOn(handlers, "updatePlugin");
    const list = handlers.listAvailablePlugins!;
    renderSettings(
      createTestClient({
        ...handlers,
        listAvailablePlugins: async (request, options) => {
          if (failRefresh && state.packInstallations[0].members.length > 1)
            throw new Error("market unavailable");
          const response = await list(request, options);
          return {
            ...response,
            plugins: response.plugins.map((plugin) =>
              plugin.id === PACK_ID
                ? {
                    ...plugin,
                    packMembers: [
                      "ora-space.python-core",
                      "ora-space.python-lint",
                    ],
                    updateStatus:
                      state.packInstallations[0].members.length === 1
                        ? ("update_available" as const)
                        : ("up_to_date" as const),
                  }
                : plugin,
            ),
          };
        },
      }),
    );
    expect(await screen.findByText("有更新")).toBeVisible();
    if (surface === "detail")
      await user.click(screen.getByText("Python development tools"));
    const button = await screen.findByRole("button", { name: "更新" });
    expect(button).toHaveAttribute("title", "补齐适用于本机的新成员");
    await user.click(button);
    expect(await screen.findByRole("img", { name: "已安装" })).toBeVisible();
    expect(screen.queryByText("有更新")).toBeNull();
    expect(install).toHaveBeenCalledTimes(1);
    expect(update).not.toHaveBeenCalled();
    expect(state.installedPlugins.map((item) => item.id)).toEqual([
      CORE_MEMBER_ID,
      LINT_MEMBER_ID,
    ]);
  },
);

/** Reinstalling a Pack refreshes the projection after filling a newly declared member. */
it("refreshes Pack installations after a reinstall fills a missing member", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithPack();
  renderSettings(client);
  const install = await screen.findByRole("button", { name: /安装|Install/ });
  await user.click(install);
  await screen.findByRole("heading", { name: /已安装集合包|Installed packs/ });

  state.packMemberPlugins.get(PACK_ID)?.push(packMember(LINT_MEMBER_ID));
  await user.click(
    await screen.findByRole("button", {
      name: /重新安装集合包|Reinstall pack/,
    }),
  );

  await waitFor(() =>
    expect(state.packInstallations[0]?.members).toHaveLength(2),
  );
  const packs = (
    await screen.findByRole("heading", {
      name: /已安装集合包|Installed packs/,
    })
  ).closest("section")!;
  expect(
    await within(packs).findByText(/ora-space\.python-lint/),
  ).toBeInTheDocument();
});

/** Displays the journaled version even when disk evidence cannot determine a member's state. */
it("shows separate reasons and recorded versions for undetermined Pack members", async () => {
  const { state, client } = clientWithPack();
  seedInstalledPack(state, [
    {
      memberId: CORE_MEMBER_ID,
      versionAtInstall: "1.4.2",
      ownership: "managed_by_pack",
      state: { state: "unreadable" },
    },
    {
      memberId: "official/ora-space.python-lint",
      versionAtInstall: "2.3.1",
      ownership: "pre_existing",
      state: { state: "resolver_unsupported" },
    },
  ]);
  renderSettings(client);

  expect(
    await screen.findByRole("img", { name: "集合包成员需要检查" }),
  ).toBeVisible();
  expect(
    await screen.findByText(/(?:Files unreadable|文件不可读).*1\.4\.2/),
  ).toBeInTheDocument();
  expect(
    await screen.findByText(
      /(?:Desktop version unsupported|Desktop 版本不支持).*2\.3\.1/,
    ),
  ).toBeInTheDocument();
  expect(screen.queryByText(/^(?:missing|缺失)$/i)).not.toBeInTheDocument();
});

/** Delisted packs keep their journaled address, which is all that separates two namesakes. */
it("shows the journaled source of installed Packs that are no longer listed", async () => {
  const { state, client } = clientWithPack();
  state.packInstallations = ["first", "second"].map((owner) => ({
    packId: `marketplace.${owner}/python-pack`,
    sourceUrl: `https://github.com/${owner}/marketplace`,
    members: [],
  }));
  renderSettings(client);

  const packs = (
    await screen.findByRole("heading", {
      name: /已安装集合包|Installed packs/,
    })
  ).closest("section")!;
  expect(
    await within(packs).findByText("https://github.com/first/marketplace"),
  ).toBeInTheDocument();
  expect(
    within(packs).getByText("https://github.com/second/marketplace"),
  ).toBeInTheDocument();
  expect(within(packs).getAllByText("python-pack")).toHaveLength(2);
});

/** A plugin a Pack brought in names that Pack; one it merely found installed does not. */
it.each(["pre_existing", "adopted"] as const)(
  "attributes installed plugins to the Pack that brought them in, excluding %s",
  async (ownership) => {
    const user = userEvent.setup();
    const { state, client } = clientWithPack();
    state.installedPlugins = [
      { ...packMember(CORE_MEMBER_ID), displayName: "Python Core" },
      { ...packMember(LINT_MEMBER_ID), displayName: "Python Lint" },
    ];
    seedInstalledPack(state, [
      {
        memberId: CORE_MEMBER_ID,
        versionAtInstall: "1.0.0",
        ownership: "managed_by_pack",
        state: { state: "expected_and_present" },
      },
      {
        memberId: LINT_MEMBER_ID,
        versionAtInstall: "1.0.0",
        ownership,
        state: { state: "expected_and_present" },
      },
    ]);
    renderSettings(client);

    expect(
      await screen.findByText("Python Core (ora-space.python-core)"),
    ).toBeInTheDocument();
    if (ownership === "adopted") {
      expect(screen.getByText(/接管|^adopted$/)).toBeInTheDocument();
    }
    await openManagePlugins(user);
    expect(
      screen.queryByText("Python Core (ora-space.python-core)"),
    ).toBeNull();
    expect(await screen.findByText("Python Lint")).toBeInTheDocument();
    expect(
      screen.getAllByText(
        /来自集合包「Python Extension Pack」|From pack “Python Extension Pack”/,
      ),
    ).toHaveLength(1);
    expect(document.querySelectorAll("[data-slot=origin-tag]")).toHaveLength(2);
  },
);

/** A failed Pack member is operation failure, even though the transport returned an outcome. */
it("reports a Pack member failure with an error toast", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithPack();
  state.installOutcome = {
    state: "pack_installed",
    members: [],
    skipped: [],
    failed: {
      pluginId: CORE_MEMBER_ID,
      errorCode: "plugin_download_failed",
      rollbackFailures: [],
    },
  };
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  const errorToast = vi
    .spyOn(toast, "error")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: /安装|Install/ }));

  await waitFor(() => expect(errorToast).toHaveBeenCalled());
  expect(successToast).not.toHaveBeenCalled();
  expect(errorToast.mock.calls[0]?.[1]?.description).toMatch(CORE_MEMBER_ID);
  expect(
    usePluginOperationStore.getState().activities[PACK_ID],
  ).toBeUndefined();
});

/** Rollback residuals remain an error and are named in the structured Pack feedback. */
it("reports Pack rollback residuals in the error toast", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithPack();
  state.installOutcome = {
    state: "pack_installed",
    members: [],
    skipped: [],
    failed: {
      pluginId: LINT_MEMBER_ID,
      errorCode: "plugin_download_failed",
      rollbackFailures: [
        { pluginId: CORE_MEMBER_ID, errorCode: "plugin_uninstall_failed" },
      ],
    },
  };
  const errorToast = vi.spyOn(toast, "error").mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: /安装|Install/ }));

  await waitFor(() => expect(errorToast).toHaveBeenCalled());
  expect(errorToast.mock.calls[0]?.[1]?.description).toMatch(CORE_MEMBER_ID);
});

/** Marketplace card and README installs consume the same Pack outcome interpreter. */
it("shows identical Pack failure feedback from card and README installs", async () => {
  const failure: InstallOutcome = {
    state: "pack_installed",
    members: [],
    skipped: [],
    failed: {
      pluginId: CORE_MEMBER_ID,
      errorCode: "plugin_download_failed",
      rollbackFailures: [],
    },
  };
  const errorToast = vi
    .spyOn(toast, "error")
    .mockClear()
    .mockImplementation(() => "toast");
  const cardFixture = clientWithPack();
  cardFixture.state.installOutcome = failure;
  const card = renderSettings(cardFixture.client);
  const cardUser = userEvent.setup();
  await cardUser.click(
    await screen.findByRole("button", { name: /安装|Install/ }),
  );
  await waitFor(() => expect(errorToast).toHaveBeenCalledOnce());
  const cardFeedback = errorToast.mock.calls[0];
  card.unmount();
  act(() => usePluginOperationStore.setState({ activities: {} }));
  errorToast.mockClear();

  const detailFixture = clientWithPack();
  detailFixture.state.installOutcome = failure;
  renderSettings(detailFixture.client);
  const detailUser = userEvent.setup();
  await detailUser.click(await screen.findByText("Python Extension Pack"));
  await detailUser.click(
    await screen.findByRole("button", { name: /安装|Install/ }),
  );

  await waitFor(() => expect(errorToast).toHaveBeenCalledOnce());
  expect(errorToast.mock.calls[0]).toEqual(cardFeedback);
});

/** Pack actions share admission with member actions across both marketplace surfaces. */
it("disables Pack install and uninstall while a member is busy and restores them afterward", async () => {
  const { state, client } = clientWithPack();
  seedInstalledPack(state, [
    {
      memberId: CORE_MEMBER_ID,
      versionAtInstall: "1.0.0",
      ownership: "pre_existing",
      state: { state: "expected_and_present" },
    },
  ]);
  renderSettings(client);
  const install = await screen.findByRole("button", {
    name: /重新安装集合包|Reinstall pack/,
  });
  const uninstall = await screen.findByRole("button", {
    name: /卸载集合包|Uninstall pack/,
  });
  expect(install).toBeEnabled();
  expect(uninstall).toBeEnabled();

  act(() => {
    expect(
      usePluginOperationStore.getState().begin(CORE_MEMBER_ID, "update"),
    ).toBe(true);
  });
  expect(install).toBeDisabled();
  expect(uninstall).toBeDisabled();
  act(() => usePluginOperationStore.getState().clear(CORE_MEMBER_ID));
  expect(install).toBeEnabled();
  expect(uninstall).toBeEnabled();
});

it("reserves all Pack members, including shared members, until the owner settles", () => {
  const operations = usePluginOperationStore.getState();
  expect(
    operations.begin(PACK_ID, "uninstall", [CORE_MEMBER_ID, LINT_MEMBER_ID]),
  ).toBe(true);
  expect(operations.begin(CORE_MEMBER_ID, "install")).toBe(false);
  expect(operations.begin(LINT_MEMBER_ID, "uninstall")).toBe(false);
  expect(
    operations.begin("official/other-pack", "install", [LINT_MEMBER_ID]),
  ).toBe(false);
  expect(operations.begin("official/unrelated", "install")).toBe(true);
  operations.clear(PACK_ID);
  expect(operations.begin(CORE_MEMBER_ID, "install")).toBe(true);
  operations.clear(CORE_MEMBER_ID);
  operations.clear("official/unrelated");
});

/** The ownership plan is a hard gate while its backend query is unresolved. */
it("disables Pack uninstall confirmation while the plan is loading", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithPack();
  seedInstalledPack(state, [
    {
      memberId: CORE_MEMBER_ID,
      versionAtInstall: "1.0.0",
      ownership: "managed_by_pack",
      state: { state: "expected_and_present" },
    },
  ]);
  vi.spyOn(handlers, "packUninstallPlan").mockImplementation(
    () => new Promise<never>(() => undefined),
  );
  renderSettings(client);

  await user.click(
    await screen.findByRole("button", { name: /卸载集合包|Uninstall pack/ }),
  );

  const dialog = await screen.findByRole("alertdialog");
  expect(
    within(dialog).getByRole("button", { name: /确认卸载|Uninstall/ }),
  ).toBeDisabled();
  expect(
    within(dialog).getByText(/正在计算卸载范围|Calculating uninstall scope/),
  ).toBeInTheDocument();
});

/** A failed plan query stays visible and cannot fall through to destructive execution. */
it("shows a Pack uninstall plan error and keeps confirmation disabled", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithPack();
  seedInstalledPack(state, []);
  vi.spyOn(handlers, "packUninstallPlan").mockRejectedValue(
    new Error("plan unavailable"),
  );
  renderSettings(client);

  await user.click(
    await screen.findByRole("button", { name: /卸载集合包|Uninstall pack/ }),
  );

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(
      /无法加载集合包卸载计划|Unable to load the pack uninstall plan/,
    ),
  ).toBeInTheDocument();
  expect(
    within(dialog).getByRole("button", { name: /确认卸载|Uninstall/ }),
  ).toBeDisabled();
});

/** Backend uninstall failure remains visible and leaves the Pack presentation intact. */
it.each([false, true])(
  "reports a Pack uninstall failure and refreshes the retry plan (offline: %s)",
  async (offline) => {
    const user = userEvent.setup();
    const { state, handlers, client } = clientWithPack();
    seedInstalledPack(state, [
      {
        memberId: CORE_MEMBER_ID,
        versionAtInstall: "1.0.0",
        ownership: "managed_by_pack",
        state: { state: "expected_and_present" },
      },
      {
        memberId: LINT_MEMBER_ID,
        versionAtInstall: "1.0.0",
        ownership: "managed_by_pack",
        state: { state: "expected_and_present" },
      },
    ]);
    let holdPlan = false;
    let resolvePlan!: () => void;
    const pendingPlan = new Promise<void>((resolve) => {
      resolvePlan = resolve;
    });
    const readPlan = handlers.packUninstallPlan!;
    vi.spyOn(handlers, "packUninstallPlan").mockImplementation(
      async (request) => {
        if (holdPlan && !offline) await pendingPlan;
        return readPlan(request);
      },
    );
    vi.spyOn(handlers, "uninstallPack").mockImplementationOnce(async () => {
      holdPlan = true;
      seedInstalledPack(state, state.packInstallations[0].members.slice(1));
      if (offline) act(() => onlineManager.setOnline(false));
      return {
        packId: PACK_ID,
        removedMemberIds: [CORE_MEMBER_ID],
        preservedMembers: [],
        alreadyMissingMemberIds: [],
        hookDeinitReports: [],
        hookConfigurationRetainedMemberIds: [],
        failed: {
          memberId: LINT_MEMBER_ID,
          errorCode: "plugin_uninstall_directory_occupied",
        },
      };
    });
    const errorToast = vi
      .spyOn(toast, "error")
      .mockImplementation(() => "toast");
    const { queryClient } = renderSettings(client);
    await user.click(
      await screen.findByRole("button", { name: /卸载集合包|Uninstall pack/ }),
    );
    const dialog = await screen.findByRole("alertdialog");
    expect(
      await within(dialog).findByText(/ora-space.python-core/),
    ).toBeInTheDocument();
    try {
      await user.click(
        await within(dialog).findByRole("button", {
          name: /确认卸载|Uninstall/,
        }),
      );

      await waitFor(() =>
        expect(errorToast).toHaveBeenCalledWith(
          expect.stringMatching(/集合包部分卸载失败|Pack uninstall incomplete/),
          expect.objectContaining({
            duration: Number.POSITIVE_INFINITY,
            closeButton: true,
          }),
        ),
      );
      expect(dialog).toBeInTheDocument();
      expect(state.packInstallations).toHaveLength(1);
      if (offline) {
        await waitFor(() => {
          expect(
            queryClient.getQueryState(pluginKeys.packUninstallPlan(PACK_ID))
              ?.fetchStatus,
          ).toBe("paused");
          expect(queryClient.isMutating()).toBe(0);
        });
        expect(
          within(dialog).getByRole("button", { name: /确认卸载|Uninstall/ }),
        ).toBeDisabled();
        expect(
          within(dialog).getByText(/ora-space.python-core/),
        ).toBeInTheDocument();
        expect(
          within(dialog).getByText(
            /等待网络恢复|Waiting for the network to reconnect/,
          ),
        ).toBeInTheDocument();
        await act(async () => onlineManager.setOnline(true));
      } else {
        await waitFor(() =>
          expect(
            queryClient.getQueryState(pluginKeys.packUninstallPlan(PACK_ID))
              ?.fetchStatus,
          ).toBe("fetching"),
        );
        expect(
          within(dialog).getByText(/ora-space.python-core/),
        ).toBeInTheDocument();
        expect(
          within(dialog).getByRole("button", { name: /确认卸载|Uninstall/ }),
        ).toBeDisabled();
        await act(async () => resolvePlan());
      }
      await waitFor(() =>
        expect(
          within(dialog).queryByText(/ora-space.python-core/),
        ).not.toBeInTheDocument(),
      );
      expect(
        within(dialog).getByText(/ora-space.python-lint/),
      ).toBeInTheDocument();
      await waitFor(() =>
        expect(
          within(dialog).getByRole("button", { name: /确认卸载|Uninstall/ }),
        ).toBeEnabled(),
      );
      await user.click(
        within(dialog).getByRole("button", { name: /确认卸载|Uninstall/ }),
      );
      await waitFor(() => expect(state.packInstallations).toHaveLength(0));
    } finally {
      resolvePlan();
      if (offline) await act(async () => onlineManager.setOnline(true));
    }
  },
);

/**
 * The pack's member plan shares the one scrollable region with the workflow warnings, so a long
 * pack never stacks two scrollers or pushes its confirm button off-screen (ora-space/circus#2144).
 */
it("lists Pack uninstall members inside the single scrollable region", async () => {
  const { state, client } = clientWithPack();
  seedInstalledPack(state, [
    {
      memberId: CORE_MEMBER_ID,
      versionAtInstall: "1.0.0",
      ownership: "managed_by_pack",
      state: { state: "expected_and_present" },
    },
  ]);
  renderSettings(
    client,
    createStubPlatform(),
    <PackUninstallConfirm
      packId={PACK_ID}
      open
      busy={false}
      onConfirm={vi.fn()}
      onOpenChange={vi.fn()}
    />,
  );
  const dialog = await screen.findByRole("alertdialog");
  const details = within(dialog).getByRole("region", { name: "移除影响详情" });
  expect(
    await within(details).findByText(/ora-space.python-core/),
  ).toBeVisible();
  expect(within(details).queryByRole("button")).toBeNull();
  await waitFor(() =>
    expect(
      within(dialog).getByRole("button", { name: /确认卸载|Uninstall/ }),
    ).toBeEnabled(),
  );
});

/** Refetching a cached plan blocks confirmation even without an in-flight uninstall mutation. */
it("blocks a cached Pack uninstall plan during online refresh with no active uninstall", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithPack();
  seedInstalledPack(state, [
    {
      memberId: CORE_MEMBER_ID,
      versionAtInstall: "1.0.0",
      ownership: "managed_by_pack",
      state: { state: "expected_and_present" },
    },
    {
      memberId: LINT_MEMBER_ID,
      versionAtInstall: "1.0.0",
      ownership: "managed_by_pack",
      state: { state: "expected_and_present" },
    },
  ]);
  const onConfirm = vi.fn();
  const { queryClient } = renderSettings(
    client,
    createStubPlatform(),
    <PackUninstallConfirm
      packId={PACK_ID}
      open
      busy={false}
      onConfirm={onConfirm}
      onOpenChange={vi.fn()}
    />,
  );
  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(/ora-space.python-core/),
  ).toBeInTheDocument();
  const confirm = within(dialog).getByRole("button", {
    name: /确认卸载|Uninstall/,
  });
  await waitFor(() => expect(confirm).toBeEnabled());

  let resolvePlan!: () => void;
  const pendingPlan = new Promise<void>((resolve) => {
    resolvePlan = resolve;
  });
  const readPlan = handlers.packUninstallPlan!;
  vi.spyOn(handlers, "packUninstallPlan").mockImplementationOnce(
    async (request) => {
      await pendingPlan;
      return readPlan(request);
    },
  );
  seedInstalledPack(state, state.packInstallations[0].members.slice(1));
  let refresh!: Promise<void>;
  act(() => {
    refresh = queryClient.invalidateQueries({
      queryKey: pluginKeys.packUninstallPlan(PACK_ID),
    });
  });
  try {
    await waitFor(() =>
      expect(
        queryClient.getQueryState(pluginKeys.packUninstallPlan(PACK_ID))
          ?.fetchStatus,
      ).toBe("fetching"),
    );
    expect(queryClient.isMutating()).toBe(0);
    expect(
      within(dialog).getByText(/ora-space.python-core/),
    ).toBeInTheDocument();
    expect(confirm).toBeDisabled();
    await user.click(confirm);
    expect(onConfirm).not.toHaveBeenCalled();
  } finally {
    await act(async () => {
      resolvePlan();
      await refresh;
    });
  }
  await waitFor(() =>
    expect(
      within(dialog).queryByText(/ora-space.python-core/),
    ).not.toBeInTheDocument(),
  );
  expect(within(dialog).getByText(/ora-space.python-lint/)).toBeInTheDocument();
  await waitFor(() => expect(confirm).toBeEnabled());
  await user.click(confirm);
  expect(onConfirm).toHaveBeenCalledOnce();
});

/** Pack uninstall removes managed members but preserves packages that predate the relationship. */
it("preserves a pre-existing member when uninstalling a Pack", async () => {
  const user = userEvent.setup();
  const { state, client, handlers } = clientWithPack();
  let releaseUninstall!: () => void;
  const pending = new Promise<void>((resolve) => {
    releaseUninstall = resolve;
  });
  const originalUninstall = handlers.uninstallPack!;
  vi.spyOn(handlers, "uninstallPack").mockImplementation(async (request) => {
    await pending;
    return originalUninstall(request);
  });
  state.installedPlugins = [
    packMember(CORE_MEMBER_ID),
    packMember(LINT_MEMBER_ID),
  ];
  seedInstalledPack(state, [
    {
      memberId: CORE_MEMBER_ID,
      versionAtInstall: "1.0.0",
      ownership: "pre_existing",
      state: { state: "expected_and_present" },
    },
    {
      memberId: LINT_MEMBER_ID,
      versionAtInstall: "1.0.0",
      ownership: "managed_by_pack",
      state: { state: "expected_and_present" },
    },
  ]);
  renderSettings(client);
  await user.click(
    await screen.findByRole("button", { name: /卸载集合包|Uninstall pack/ }),
  );
  const dialog = await screen.findByRole("alertdialog");
  await user.click(
    await within(dialog).findByRole("button", {
      name: /确认卸载|Uninstall/,
    }),
  );

  expect(within(dialog).getByRole("button", { name: "取消" })).toBeDisabled();
  await user.keyboard("{Escape}");
  expect(dialog).toBeVisible();
  expect(usePluginOperationStore.getState().activities[PACK_ID]).toMatchObject({
    state: "pending",
    kind: "uninstall",
    relatedIds: [CORE_MEMBER_ID, LINT_MEMBER_ID],
  });
  expect(
    usePluginOperationStore.getState().begin(CORE_MEMBER_ID, "update"),
  ).toBe(false);
  expect(
    usePluginOperationStore.getState().begin(LINT_MEMBER_ID, "uninstall"),
  ).toBe(false);
  await act(async () => releaseUninstall());
  await waitFor(() => expect(state.packInstallations).toHaveLength(0));
  await waitFor(() =>
    expect(
      usePluginOperationStore.getState().activities[PACK_ID],
    ).toBeUndefined(),
  );
  expect(state.installedPlugins.map((plugin) => plugin.id)).toEqual([
    CORE_MEMBER_ID,
  ]);
  await waitFor(() =>
    expect(
      screen.queryByRole("heading", { name: /已安装集合包|Installed packs/ }),
    ).not.toBeInTheDocument(),
  );
  expect(await screen.findByRole("button", { name: "安装" })).toBeEnabled();
});

/** Marketplace cards expose native byte progress while a package download is pending. */
it("shows marketplace plugin download progress", async () => {
  const user = userEvent.setup();
  const { client, handlers } = clientWithWeather();
  vi.spyOn(handlers, "installPlugin").mockImplementation(
    () => new Promise<never>(() => undefined),
  );
  let reportProgress:
    | ((progress: {
        pluginId: string;
        downloaded: number;
        total: number | null;
      }) => void)
    | undefined;
  const platform: PlatformAdapter = {
    ...createStubPlatform(),
    pluginMarketplace: {
      onInstallProgress: async (listener) => {
        reportProgress = listener;
        return () => undefined;
      },
      onAutoSyncChanged: async () => () => undefined,
    },
  };
  renderSettings(client, platform);

  await user.click(await screen.findByRole("button", { name: /安装|Install/ }));
  act(() => {
    reportProgress?.({
      pluginId: "official/weather",
      downloaded: 4,
      total: 10,
    });
  });

  expect(
    await screen.findByRole("progressbar", {
      name: /插件下载进度|Plugin download progress/,
    }),
  ).toHaveAttribute("aria-valuenow", "40");
  expect(screen.queryByText("40%")).not.toBeInTheDocument();
  expect(document.querySelector('[data-slot="progress"]')).toBeNull();
});

/** A locally newer installation is read-only in every marketplace surface. */
it.each(["market", "manager", "detail"])(
  "does not offer a downgrade in %s",
  async (surface) => {
    const user = userEvent.setup();
    const { state, client, handlers } = clientWithWeather();
    state.installedPlugins.push({ ...weatherInstalled(), version: "1.3.0" });
    state.availablePlugins[0]!.updateStatus = "local_newer";
    const update = vi.spyOn(handlers, "updatePlugin");
    renderSettings(client);
    if (surface === "manager") await openManagePlugins(user);
    if (surface === "detail")
      await user.click(await screen.findByText("Weather"));
    const note = /1\.3\.0.*1\.2\.0/;
    if (surface === "market") {
      const card = await screen.findByRole("button", { description: note });
      expect(card).toHaveAttribute("tabindex", "0");
    } else {
      expect(await screen.findByText(note)).toBeVisible();
      if (surface === "detail")
        expect(
          screen.getByRole("button", { name: /卸载|Uninstall/ }),
        ).toBeEnabled();
    }
    expect(
      screen.queryByRole("button", { name: /^(更新|Update)$/ }),
    ).toBeNull();
    expect(update).not.toHaveBeenCalled();
  },
);

/** Replace the fixtures so stale query objects cannot observe a mutation by reference. */
it("clears a stale update after rescanning installed plugins", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  state.installedPlugins = [{ ...weatherInstalled(), version: "1.1.0" }];
  state.availablePlugins[0]!.updateStatus = "update_available";
  renderSettings(client);
  await openManagePlugins(user);
  const update = { name: /^(更新|Update)$/ };
  expect(await screen.findByRole("button", update)).toBeEnabled();
  state.installedPlugins = [weatherInstalled()];
  state.availablePlugins = [
    { ...state.availablePlugins[0]!, updateStatus: "up_to_date" },
  ];
  await user.click(
    await screen.findByRole("button", {
      name: /扫描已安装插件|Scan installed plugins/,
    }),
  );
  await waitFor(() => expect(screen.queryByRole("button", update)).toBeNull());
});

it("does not reopen a removed marketplace detail when the listing returns", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  const { queryClient } = renderSettings(client);
  await user.click(await screen.findByText("Weather"));
  expect(screen.queryByPlaceholderText(/搜索插件|Search plugins/)).toBeNull();
  const listings = state.availablePlugins;
  const refresh = async () => {
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: pluginKeys.availablePlugins,
      });
    });
  };
  state.availablePlugins = [];
  await refresh();
  expect(
    await screen.findByPlaceholderText(/搜索插件|Search plugins/),
  ).toBeVisible();
  state.availablePlugins = listings;
  await refresh();
  expect(await screen.findByText("Weather plugin")).toBeVisible();
  expect(screen.getByPlaceholderText(/搜索插件|Search plugins/)).toBeVisible();
});

/** Marketplace updates reuse the durable byte-progress presentation used by installs. */
it("shows marketplace plugin update download progress", async () => {
  const user = userEvent.setup();
  const { state, client, handlers } = clientWithWeather();
  state.availablePlugins[0]!.updateStatus = "update_available";
  state.installedPlugins.push({
    ...weatherInstalled(),
    version: "1.1.0",
  });
  vi.spyOn(handlers, "updatePlugin").mockImplementation(
    () => new Promise<never>(() => undefined),
  );
  let reportProgress:
    | ((progress: {
        pluginId: string;
        downloaded: number;
        total: number | null;
      }) => void)
    | undefined;
  const platform: PlatformAdapter = {
    ...createStubPlatform(),
    pluginMarketplace: {
      onInstallProgress: async (listener) => {
        reportProgress = listener;
        return () => undefined;
      },
      onAutoSyncChanged: async () => () => undefined,
    },
  };
  renderSettings(client, platform);

  await user.click(await screen.findByRole("button", { name: /更新|Update/ }));
  act(() => {
    reportProgress?.({
      pluginId: "official/weather",
      downloaded: 3,
      total: 4,
    });
  });

  const progress = await screen.findByRole("progressbar", {
    name: /插件下载进度|Plugin download progress/,
  });
  expect(progress).toHaveAttribute("aria-valuenow", "75");
  const updateIcon = progress.querySelector(".tabler-icon-arrow-big-up-lines");
  expect(updateIcon).toBeInTheDocument();
  expect(updateIcon).not.toHaveClass("animate-bounce");
});

/** The installed-plugin update action stays visually light instead of drawing a box around it. */
it("renders the managed plugin update action without an outline", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  state.availablePlugins[0]!.updateStatus = "update_available";
  state.installedPlugins.push({
    ...weatherInstalled(),
    version: "1.1.0",
  });
  renderSettings(client);

  await openManagePlugins(user);

  expect(
    await screen.findByRole("button", { name: /更新|Update/ }),
  ).not.toHaveClass("border-border");
});

/** The managed update action names the active operation instead of retaining its idle label. */
it("labels a managed plugin update as updating while it downloads", async () => {
  const user = userEvent.setup();
  const { state, client, handlers } = clientWithWeather();
  state.availablePlugins[0]!.updateStatus = "update_available";
  state.installedPlugins.push({
    ...weatherInstalled(),
    version: "1.1.0",
  });
  vi.spyOn(handlers, "updatePlugin").mockImplementation(
    () => new Promise<never>(() => undefined),
  );
  renderSettings(client);
  await openManagePlugins(user);

  await user.click(await screen.findByRole("button", { name: /更新|Update/ }));

  expect(
    await screen.findByRole("button", { name: /更新中|Updating/ }),
  ).toBeDisabled();
});

/** A sync control pulls the marketplace source through the backend. */
it("syncs the marketplace through the backend", async () => {
  const user = userEvent.setup();
  const { client } = clientWithWeather();
  const syncSpy = vi.spyOn(client.plugin, "syncAvailable");
  renderSettings(client);

  await user.click(
    await screen.findByRole("button", {
      name: /同步插件市场|Sync marketplace/,
    }),
  );

  await waitFor(() => expect(syncSpy).toHaveBeenCalled());
});

/** A failed marketplace sync surfaces an error toast instead of failing silently. */
it("reports a failed marketplace sync", async () => {
  const user = userEvent.setup();
  const { client, handlers } = clientWithWeather();
  vi.spyOn(handlers, "syncAvailablePlugins").mockRejectedValue(
    new Error("marketplace unreachable"),
  );
  const errorToast = vi
    .spyOn(toast, "error")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(
    await screen.findByRole("button", {
      name: /同步插件市场|Sync marketplace/,
    }),
  );

  await waitFor(() => expect(errorToast).toHaveBeenCalled());
  expect(errorToast.mock.calls[0]?.[0]).toEqual(
    expect.stringMatching(
      /同步插件市场失败|Failed to sync the plugin marketplace/,
    ),
  );
});

/**
 * A source that could not be refreshed keeps its previous listings, so the page has to say which
 * ones they are instead of presenting a partly stale catalog as freshly synced.
 */
it("names the marketplace sources that could not be refreshed", async () => {
  const { state, client } = clientWithWeather();
  state.marketplaceSourceFailures = [
    {
      url: "https://github.com/acme/plugins",
      message:
        "fatal: unable to access 'https://github.com/acme/plugins/': Could not resolve host: github.com",
    },
  ];
  renderSettings(client);

  const notice = await screen.findByText(
    /1 个市场源同步失败|1 marketplace source failed to sync/,
  );
  expect(notice).toBeVisible();
  expect(
    screen.getByText(/以下源未能刷新|These sources could not be refreshed/),
  ).toBeVisible();
  expect(
    screen.getByText(
      /^https:\/\/github\.com\/acme\/plugins\s*[（(]fatal: unable to access .*Could not resolve host: github\.com[）)]$/,
    ),
  ).toBeVisible();
});

/** A sync that refreshed only part of the catalog reports the rest instead of claiming success. */
it("reports the sources a manual sync could not refresh", async () => {
  const user = userEvent.setup();
  const { client, handlers } = clientWithWeather();
  vi.spyOn(handlers, "syncAvailablePlugins").mockResolvedValue({
    updatedAt: 1n,
    plugins: [],
    failedSources: [
      {
        url: "https://github.com/acme/plugins",
        message: "git fetch failed",
      },
    ],
  });
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(
    await screen.findByRole("button", {
      name: /同步插件市场|Sync marketplace/,
    }),
  );

  await waitFor(() => expect(warningToast).toHaveBeenCalled());
  expect(warningToast.mock.calls[0]?.[0]).toEqual(
    expect.stringMatching(
      /1 个市场源同步失败|1 marketplace source failed to sync/,
    ),
  );
});

/** Importing a local archive goes through the backend and commits an enabled package. */
it("imports a local archive through the backend", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  state.importTarget = weatherInstalled();
  const platform = createStubPlatform();
  platform.selectPath = vi.fn().mockResolvedValue("C:/downloads/weather.orax");
  const importSpy = vi.spyOn(client.plugin, "import");
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client, platform);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /导入插件|Import plugin/ }),
  );

  await waitFor(() =>
    expect(importSpy).toHaveBeenCalledWith({
      path: "C:/downloads/weather.orax",
      hookExecutionAcknowledged: false,
    }),
  );
  await waitFor(() => expect(state.installedPlugins).toHaveLength(1));
  expect(state.installedPlugins[0]).toMatchObject({
    id: "official/weather",
  });
  expect(successToast).toHaveBeenCalledWith(
    expect.stringMatching(/插件已导入|Plugin imported/),
  );
});

/**
 * A workflow package reports every document and the plugin readiness of the workflows it created,
 * instead of a bare success (ora-space/circus#978).
 */
it("reports the workflow documents and their plugin readiness after importing a package", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
    {
      state: "failed",
      sourceFile: "assets/workflows/2.0.0.json",
      reason: "document is not valid JSON",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  const platform = createStubPlatform();
  platform.selectPath = vi
    .fn()
    .mockResolvedValue("C:/downloads/workflows.orax");
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client, platform);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /导入插件|Import plugin/ }),
  );

  const report = await screen.findByRole("dialog");
  expect(
    within(report).getByText(/工作流导入结果|Workflow import result/),
  ).toBeVisible();
  expect(within(report).getByText("发布流程")).toBeVisible();
  // The workflow's own graph decides its readiness, so the missing Skill is named with its node.
  expect(within(report).getAllByText("release-notes").length).toBeGreaterThan(
    0,
  );
  expect(within(report).getByText(/用于：编写发布说明/)).toBeVisible();
  expect(
    within(report).getByText(/1 项启用依赖尚未就绪|1 enabled dependenc/),
  ).toBeVisible();
  expect(
    within(report).getByRole("button", { name: /去安装|Install/ }),
  ).toBeVisible();
  // A refused document is reported by its own path and the backend's reason, not just counted.
  expect(within(report).getByText("assets/workflows/2.0.0.json")).toBeVisible();
  expect(within(report).getByText("document is not valid JSON")).toBeVisible();
  expect(successToast.mock.calls[0]).toEqual([
    expect.stringMatching(/插件已导入|Plugin imported/),
  ]);
});

/** A package whose documents all imported lists every workflow and has no refusal section. */
it("lists every imported workflow without a refusal section", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
    {
      state: "imported",
      sourceFile: "assets/workflows/2.0.0.json",
      workflowId: "workflow-4",
      name: "回归流程",
      version: "2.0.0",
    },
  ];
  seedImportedWorkflow(state, "workflow-1", "发布流程", agentGraph());
  seedImportedWorkflow(state, "workflow-4", "回归流程", agentGraph());
  const platform = createStubPlatform();
  platform.selectPath = vi
    .fn()
    .mockResolvedValue("C:/downloads/workflows.orax");
  renderSettings(client, platform);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /导入插件|Import plugin/ }),
  );

  const report = await screen.findByRole("dialog");
  expect(
    within(report).getByText(/已导入 2 个工作流|Imported 2 workflow/),
  ).toBeVisible();
  expect(within(report).getByText("发布流程")).toBeVisible();
  expect(within(report).getByText("回归流程")).toBeVisible();
  expect(
    within(report).queryByText(/个文档未导入|document\(s\) were not imported/),
  ).toBeNull();
});

/**
 * A catalog that cannot be read must not become a verdict: an empty list would report every
 * referenced plugin as missing, which is a different and wrong answer.
 */
it("reports an unreadable plugin catalog instead of a dependency verdict", async () => {
  const user = userEvent.setup();
  const { state, handlers } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  const client = createTestClient({
    ...handlers,
    listInstalledPlugins: async () => {
      throw new Error("plugin list unavailable");
    },
  });
  const platform = createStubPlatform();
  platform.selectPath = vi
    .fn()
    .mockResolvedValue("C:/downloads/workflows.orax");
  renderSettings(client, platform);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /导入插件|Import plugin/ }),
  );

  const report = await screen.findByRole("dialog");
  expect(
    await within(report).findByText(
      /无法读取已安装插件|Unable to read the installed plugins/,
    ),
  ).toBeVisible();
  expect(
    within(report).queryByText(/项启用依赖尚未就绪|enabled dependenc/),
  ).toBeNull();
});

/**
 * The settings entry reaches the same dependency verdict as the editor's import preview, and its
 * install link resolves inside the pane instead of waiting for a later mount of the deep link.
 */
it("offers the missing dependency's install entry from the import report", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.installedPlugins.push({
    ...weatherInstalled(),
    id: "official/mcp-weather",
    name: "mcp-weather",
    displayName: "Weather MCP",
    kind: "mcp",
    configuration: { state: "available", completeness: "complete" },
  });
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({
      skills: ["release-notes"],
      mcps: ["official/mcp-weather"],
    }),
  );
  const platform = createStubPlatform();
  platform.selectPath = vi
    .fn()
    .mockResolvedValue("C:/downloads/workflows.orax");
  renderSettings(client, platform);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /导入插件|Import plugin/ }),
  );

  const report = await screen.findByRole("dialog");
  // The installed MCP reads as ready while the missing Skill keeps its install entry.
  expect(within(report).getByText("Weather MCP")).toBeVisible();
  expect(within(report).getAllByText("release-notes").length).toBeGreaterThan(
    0,
  );
  expect(within(report).getAllByText(/用于：编写发布说明/)).toHaveLength(2);
  expect(within(report).getByText("已安装")).toBeVisible();
  expect(within(report).getAllByText("未安装").length).toBeGreaterThan(0);

  await user.click(
    within(report).getByRole("button", { name: /去安装|Install/ }),
  );

  // The report closes and the manager hands the id to the marketplace search it already owns.
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(
    await screen.findByRole("textbox", { name: /搜索插件|Search plugins/ }),
  ).toHaveValue("release-notes");
});

/**
 * A package whose documents were all refused created no workflow, so the report carries only what
 * was refused: an import count of zero plus a "needs no plugins" verdict would describe a workflow
 * that never arrived (ora-space/circus#984).
 */
it("reports only the refused documents when the package created no workflow", async () => {
  const user = userEvent.setup();
  const { state, handlers } = clientWithWeather();
  const listSkills = vi.fn(async () => {
    throw new Error("No dependency catalog is needed for refused documents");
  });
  const client = createTestClient({ ...handlers, listSkills });
  state.importTarget = weatherInstalled();
  state.importedWorkflows = [
    {
      state: "failed",
      sourceFile: "assets/workflows/1.0.0.json",
      reason: "document is not valid JSON",
    },
  ];
  renderSettings(client, platformPickingWorkflowPackage());

  const report = await openImportReport(user);
  expect(
    await within(report).findByText("assets/workflows/1.0.0.json"),
  ).toBeVisible();
  expect(within(report).getByText("document is not valid JSON")).toBeVisible();
  // The refusal header names its count in the section's accessible name as well as on screen.
  expect(
    within(report).getByRole("region", {
      name: /1 个文档未导入|1 document/,
    }),
  ).toBeVisible();
  expect(
    within(report).queryByText(/已导入 \d+ 个工作流|Imported \d+ workflow/),
  ).toBeNull();
  expect(
    within(report).queryByText(/没有启用的|have no enabled MCP/),
  ).toBeNull();
  expect(listSkills).not.toHaveBeenCalled();
});

/** Catalog failures must not erase import outcomes that the backend already returned. */
it.each(["listSkills", "listInstalledPlugins"] as const)(
  "preserves imported and refused documents when %s fails",
  async (operation) => {
    const user = userEvent.setup();
    const { state, handlers } = clientWithWorkflowPackage();
    state.importTarget = weatherInstalled();
    state.importedWorkflows = [
      {
        state: "imported",
        sourceFile: "assets/workflows/1.0.0.json",
        workflowId: "workflow-1",
        name: "发布流程",
        version: "1.0.0",
      },
      {
        state: "failed",
        sourceFile: "assets/workflows/broken.json",
        reason: "document is not valid JSON",
      },
    ];
    seedImportedWorkflow(state, "workflow-1", "发布流程", agentGraph());
    const client = createTestClient({
      ...handlers,
      [operation]: async () => {
        throw new Error("catalog unavailable");
      },
    });
    renderSettings(client, platformPickingWorkflowPackage());

    const report = await openImportReport(user);
    await within(report).findByText(
      /无法读取已安装插件|Unable to read the installed plugins/,
    );
    expect(
      within(report).getByText(/已导入 1 个工作流|Imported 1 workflow/),
    ).toBeVisible();
    expect(within(report).getByText("发布流程")).toBeVisible();
    expect(
      within(report).getByText("assets/workflows/broken.json"),
    ).toBeVisible();
    expect(
      within(report).getByText("document is not valid JSON"),
    ).toBeVisible();
    expect(
      within(report).queryByText(/可以直接运行|can run right away/),
    ).toBeNull();
    expect(
      within(report).queryByText(/没有启用的|have no enabled MCP/),
    ).toBeNull();
  },
);

/** Import results remain visible while the independent dependency catalog is still loading. */
it("preserves import outcomes while the Skills catalog is pending", async () => {
  const user = userEvent.setup();
  const { state, handlers } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
    {
      state: "failed",
      sourceFile: "assets/workflows/broken.json",
      reason: "document is not valid JSON",
    },
  ];
  seedImportedWorkflow(state, "workflow-1", "发布流程", agentGraph());
  let completeCatalog!: () => void;
  const catalog = new Promise<{ skills: []; storageRootReachable: boolean }>(
    (resolve) => {
      completeCatalog = () =>
        resolve({ skills: [], storageRootReachable: true });
    },
  );
  const client = createTestClient({
    ...handlers,
    listSkills: () => catalog,
  });
  renderSettings(client, platformPickingWorkflowPackage());

  const report = await openImportReport(user);
  expect(
    within(report).getByText(/正在检查插件依赖|Checking the plugins/),
  ).toBeVisible();
  expect(within(report).getByText("发布流程")).toBeVisible();
  expect(
    within(report).getByText("assets/workflows/broken.json"),
  ).toBeVisible();
  expect(within(report).getByText("document is not valid JSON")).toBeVisible();
  expect(
    within(report).queryByText(/没有启用的|have no enabled MCP/),
  ).toBeNull();

  await act(async () => completeCatalog());
  expect(
    await within(report).findByText(/没有启用的|have no enabled MCP/),
  ).toBeVisible();
  expect(
    within(report).getByText("assets/workflows/broken.json"),
  ).toBeVisible();
});

/**
 * A workflow whose graph cannot be read back has no readiness of its own, so the summary must not
 * turn that into a package-wide verdict: claiming it references nothing would be a statement about
 * the workflows it could inspect, and there were none (ora-space/circus#984).
 */
it("withholds the readiness verdict when no imported graph could be read", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  // The record the import returned cannot be read back, the way a removed or locked one behaves.
  renderSettings(client, platformPickingWorkflowPackage());

  const report = await openImportReport(user);
  expect(
    await within(report).findByText(
      /无法读取「发布流程」的图|Unable to read the graph/,
    ),
  ).toBeVisible();
  expect(
    within(report).getByText(/1 个工作流的图无法读取|graph of 1 workflow/),
  ).toBeVisible();
  expect(
    within(report).queryByText(/没有启用的|have no enabled MCP/),
  ).toBeNull();
  expect(
    within(report).queryByText(/可以直接运行|can run right away/),
  ).toBeNull();
});

/**
 * A readable workflow that references nothing must not make the package "ready" while another
 * workflow's graph is still unread: the verdict would cover part of what the import created.
 */
it("keeps a partly unreadable package from claiming the workflows can run", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
    {
      state: "imported",
      sourceFile: "assets/workflows/2.0.0.json",
      workflowId: "workflow-4",
      name: "回归流程",
      version: "2.0.0",
    },
  ];
  seedImportedWorkflow(state, "workflow-1", "发布流程", agentGraph());
  // `workflow-4` is never seeded, so only the first workflow can be inspected.
  renderSettings(client, platformPickingWorkflowPackage());

  const report = await openImportReport(user);
  expect(
    await within(report).findByText(
      /无法读取「回归流程」的图|Unable to read the graph/,
    ),
  ).toBeVisible();
  expect(
    within(report).getByText(/1 个工作流的图无法读取|graph of 1 workflow/),
  ).toBeVisible();
  expect(
    within(report).queryByText(/可以直接运行|can run right away/),
  ).toBeNull();
  expect(
    within(report).queryByText(/没有启用的|have no enabled MCP/),
  ).toBeNull();
});

/** A referenced MCP that still needs configuration is finished in this pane's own editor. */
it("opens an imported MCP's configuration from the report", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.installedPlugins.push({
    ...weatherInstalled(),
    id: "official/mcp-weather",
    name: "mcp-weather",
    displayName: "Weather MCP",
    kind: "mcp",
    configuration: { state: "available", completeness: "incomplete" },
  });
  state.pluginConfigurations.set("official/mcp-weather", {
    pluginId: "official/mcp-weather",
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
          order: 1n,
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
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ mcps: ["official/mcp-weather"] }),
  );
  renderSettings(client, platformPickingWorkflowPackage());

  const report = await openImportReport(user);
  expect(within(report).getByText("Weather MCP")).toBeVisible();
  expect(
    within(report).getAllByText(/不可用|Unavailable/).length,
  ).toBeGreaterThan(0);
  await user.click(
    within(report).getByRole("button", { name: /去配置|Configure/ }),
  );

  // The manager keeps ownership of the destination: its editor opens on the declared fields.
  expect(await screen.findByLabelText(/Endpoint/)).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).toBeNull();
});

/** An MCP whose declaration is invalid is inspected in the manager row that reports the error. */
it("reveals an invalid MCP from the report despite an existing manager search", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.installedPlugins.push({
    ...weatherInstalled(),
    id: "official/mcp-broken",
    name: "mcp-broken",
    displayName: "Broken MCP",
    kind: "mcp",
    installationValidity: {
      validity: "invalid_declaration",
      errorCode: "invalid_manifest",
    },
  });
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ mcps: ["official/mcp-broken"] }),
  );
  renderSettings(client, platformPickingWorkflowPackage());

  await openManagePlugins(user);
  await user.type(
    screen.getByRole("textbox", { name: /搜索插件|Search plugins/ }),
    "no-match-before-import",
  );
  expect(screen.queryByText("Broken MCP")).toBeNull();
  await user.click(
    screen.getByRole("button", { name: /导入插件|Import plugin/ }),
  );
  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("Broken MCP")).toBeVisible();
  expect(
    within(report).getByText(
      "1 个 MCP 已安装但当前不可用。启动不受影响，但运行到使用它的节点时会失败，请检查其状态或配置。",
    ),
  ).toBeVisible();
  expect(within(report).getByRole("status")).toHaveClass("bg-blue-500/10");
  expect(within(report).getByText("不可用")).toHaveClass("bg-muted");
  expect(within(report).queryByText(/项启用依赖尚未就绪/)).toBeNull();
  await user.click(
    within(report).getByRole("button", { name: /去查看|Review/ }),
  );

  // The manager already owns the row, so the report steps aside and leaves the error in view.
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(
    screen.getByText(/配置声明无效|Invalid configuration declaration/),
  ).toBeVisible();
  expect(
    screen.getByRole("textbox", { name: /搜索插件|Search plugins/ }),
  ).toHaveValue("official/mcp-broken");
});

/**
 * The dependency jump names one MCP by id, so an installed package whose id merely extends it
 * stays out of the list, exactly like a member link from the report.
 */
it("locates an invalid MCP by id from the report while another installed id extends it as a prefix", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  const BROKEN_MCP_ID = "official/mcp-broken";
  state.importTarget = weatherInstalled();
  state.installedPlugins.push(
    {
      ...weatherInstalled(),
      id: BROKEN_MCP_ID,
      name: "mcp-broken",
      displayName: "Broken MCP",
      kind: "mcp",
      installationValidity: {
        validity: "invalid_declaration",
        errorCode: "invalid_manifest",
      },
    },
    {
      ...weatherInstalled(),
      id: `${BROKEN_MCP_ID}-v2`,
      name: "mcp-broken-v2",
      displayName: "Broken MCP v2",
      kind: "mcp",
    },
  );
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ mcps: [BROKEN_MCP_ID] }),
  );
  renderSettings(client, platformPickingWorkflowPackage());

  const report = await openImportReport(user);
  await user.click(
    within(report).getByRole("button", { name: /去查看|Review/ }),
  );

  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(
    screen.getByRole("textbox", { name: /搜索插件|Search plugins/ }),
  ).toHaveValue(BROKEN_MCP_ID);
  expect(screen.getByText(BROKEN_MCP_ID)).toBeVisible();
  expect(screen.queryByText(`${BROKEN_MCP_ID}-v2`)).not.toBeInTheDocument();
});

/** An unusable Skill is reviewed on the Skills page, which this pane opens through Settings. */
it("sends an unavailable Skill to the Skills settings page", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.skills.skills.push({
    id: "skill-release-notes",
    namespace: "local",
    name: "release-notes",
    description: "Writes release notes",
    source: { kind: "local" },
    availability: "unavailable",
  });
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  act(() =>
    useUiStore.setState({ settingsOpen: false, settingsCategory: "plugins" }),
  );
  renderSettings(client, platformPickingWorkflowPackage());

  const report = await openImportReport(user);
  expect(within(report).getByText("1 项启用依赖尚未就绪。")).toBeVisible();
  expect(within(report).getByRole("status")).toHaveClass("bg-amber-500/10");
  expect(within(report).getByText("不可用")).toHaveClass("bg-amber-500/10");
  expect(
    within(report).getByText(/启动前请补齐缺失依赖、修复不可用 Skill/),
  ).toBeVisible();
  expect(within(report).queryByText(/个 MCP 已安装但当前不可用/)).toBeNull();
  expect(within(report).getAllByText("release-notes").length).toBeGreaterThan(
    0,
  );
  await user.click(
    within(report).getByRole("button", { name: /去查看|Review/ }),
  );

  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  // The Skills page belongs to Settings, so the pane hands the destination to Settings itself.
  const ui = useUiStore.getState();
  expect(ui.settingsOpen).toBe(true);
  expect(ui.settingsCategory).toBe("skills");
  act(() => useUiStore.setState({ settingsOpen: false }));
});

/** An unreadable Skill is reported as a read failure and reviewed on the Skills page. */
it("reports an unreadable Skill as read failed instead of unavailable in the import report", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.skills.skills.push(
    {
      id: "skill-locked",
      namespace: "local",
      name: "release-notes",
      description: "Writes release notes",
      source: { kind: "local" },
      availability: "unknown",
    },
    {
      id: "skill-missing",
      namespace: "local",
      name: "missing-skill",
      description: "Missing package",
      source: { kind: "local" },
      availability: "unavailable",
    },
  );
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes", "missing-skill"] }),
  );
  act(() =>
    useUiStore.setState({ settingsOpen: false, settingsCategory: "plugins" }),
  );
  renderSettings(client, platformPickingWorkflowPackage());

  const report = await openImportReport(user);
  expect(
    await within(report).findByText("2 项启用依赖尚未就绪。"),
  ).toBeVisible();
  expect(within(report).getByRole("status")).toHaveClass("bg-amber-500/10");
  expect(
    within(report).getByText(/或检查读取失败 Skill 的磁盘与权限后重试读取/),
  ).toBeVisible();
  expect(within(report).queryByText(/重新上传|重建/)).not.toBeInTheDocument();
  const lockedRow = within(report)
    .getAllByText("release-notes")[0]!
    .closest("li");
  const unavailableRow = within(report)
    .getAllByText("missing-skill")[0]!
    .closest("li");
  if (lockedRow === null || unavailableRow === null) {
    throw new Error("dependency rows are not rendered");
  }
  expect(within(lockedRow).getByText("读取失败")).toHaveClass(
    "bg-amber-500/10",
  );
  expect(within(unavailableRow).getByText("不可用")).toHaveClass(
    "bg-amber-500/10",
  );
  await user.click(
    within(lockedRow).getByRole("button", { name: /去查看|Review/ }),
  );

  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  const ui = useUiStore.getState();
  expect(ui.settingsOpen).toBe(true);
  expect(ui.settingsCategory).toBe("skills");
  act(() => useUiStore.setState({ settingsOpen: false }));
});

/**
 * Installs a Workflow package that carries a document the local machine cannot run yet: the
 * market entry must answer with the same per-workflow dependency report as the local import
 * (ora-space/circus#1270).
 */
it("reports workflow dependencies after a marketplace install", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedWorkflows = [
    {
      state: "imported",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "安装" }));

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText(/工作流导入结果/)).toBeVisible();
  expect(within(report).getByText("发布流程")).toBeVisible();
  // The workflow's own graph is the authority: the missing Skill is named with its node.
  expect(within(report).getAllByText("release-notes").length).toBeGreaterThan(
    0,
  );
  expect(within(report).getByText(/用于：编写发布说明/)).toBeVisible();
  expect(within(report).getByText(/1 项启用依赖尚未就绪/)).toBeVisible();
  expect(within(report).getByRole("button", { name: /去安装/ })).toBeVisible();
});

/**
 * An Agent node may carry an explicit `agentConfig: null`; the backend imports it as-is, so the
 * report has to read it as "no bindings" instead of dereferencing null and unmounting the whole
 * app on the first render (ora-space/circus#1281).
 */
it("reports a marketplace install whose Agent node has a null agent config", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedWorkflows = [
    {
      state: "imported",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    JSON.stringify({
      viewport: { x: 0, y: 0, zoom: 1 },
      nodes: [
        {
          id: "agent-1",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: {
            kind: "agent",
            title: "编写发布说明",
            agentConfig: null,
          },
        },
      ],
      edges: [],
      annotations: [],
      globalVariables: [],
    }),
  );
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "安装" }));

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText(/工作流导入结果/)).toBeVisible();
  expect(within(report).getByText("发布流程")).toBeVisible();
  // A null binding is an empty binding list, not an unreadable graph.
  expect(
    within(report).getByText(/没有启用的 MCP 或 Skill 依赖/),
  ).toBeVisible();
  expect(within(report).queryByText(/无法读取「发布流程」的图/)).toBeNull();
});

/** An upgrade that delivers documents reports them too, not only a first install. */
it("reports workflow dependencies after a marketplace update", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.availablePlugins[0]!.updateStatus = "update_available";
  state.installedPlugins.push({ ...weatherInstalled(), version: "1.1.0" });
  state.updatedWorkflows = [
    {
      state: "imported",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "更新" }));

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText(/工作流导入结果/)).toBeVisible();
  expect(within(report).getByText("发布流程")).toBeVisible();
  expect(within(report).getByText(/1 项启用依赖尚未就绪/)).toBeVisible();
});

/** The detail page is the same install entry, so it reports the same dependency result. */
it("reports workflow dependencies after installing from the detail page", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.pluginReadmes.set("official/weather", "# Weather");
  state.installedWorkflows = [
    {
      state: "imported",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  renderSettings(client);

  await user.click(await screen.findByText("Weather"));
  await user.click(await screen.findByRole("button", { name: "安装" }));

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("发布流程")).toBeVisible();
  expect(within(report).getByText(/1 项启用依赖尚未就绪/)).toBeVisible();

  // The fix link resolves in the marketplace list the detail page came from, not a later mount.
  await user.click(within(report).getByRole("button", { name: /去安装/ }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(screen.getByRole("textbox", { name: "搜索插件" })).toHaveValue(
    "release-notes",
  );
});

/** Upgrading from the detail page reports newly delivered documents the same way an install does. */
it("reports workflow dependencies after upgrading from the detail page", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.pluginReadmes.set("official/weather", "# Weather");
  state.availablePlugins[0]!.updateStatus = "update_available";
  state.installedPlugins.push({ ...weatherInstalled(), version: "1.1.0" });
  state.updatedWorkflows = [
    {
      state: "imported",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  renderSettings(client);

  await user.click(await screen.findByText("Weather"));
  await user.click(await screen.findByRole("button", { name: "更新" }));

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("发布流程")).toBeVisible();
  expect(within(report).getByText(/1 项启用依赖尚未就绪/)).toBeVisible();
});

/**
 * Upgrading from the installed manager resolves missing dependencies inside the current pane,
 * instead of queuing a Settings request that would only run on a future mount.
 */
it("resolves dependencies in-pane when upgrading from the plugin manager", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.availablePlugins[0]!.updateStatus = "update_available";
  state.installedPlugins.push({ ...weatherInstalled(), version: "1.1.0" });
  state.updatedWorkflows = [
    {
      state: "imported",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(await screen.findByRole("button", { name: "更新" }));

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("发布流程")).toBeVisible();
  expect(within(report).getByText(/1 项启用依赖尚未就绪/)).toBeVisible();

  await user.click(within(report).getByRole("button", { name: /去安装/ }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(screen.getByRole("textbox", { name: "搜索插件" })).toHaveValue(
    "release-notes",
  );
  expect(useUiStore.getState().pluginSettingsRequest).toBeNull();
});

/** A marketplace card report opens the MCP configuration editor immediately when configuring. */
it("opens the MCP configuration editor from a marketplace card report", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    id: "official/mcp-weather",
    name: "mcp-weather",
    displayName: "Weather MCP",
    kind: "mcp",
    configuration: { state: "available", completeness: "incomplete" },
  });
  state.pluginConfigurations.set("official/mcp-weather", {
    pluginId: "official/mcp-weather",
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
          order: 1n,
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
  state.installedWorkflows = [
    {
      state: "imported",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ mcps: ["official/mcp-weather"] }),
  );
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "安装" }));

  const report = await screen.findByRole("dialog");
  await user.click(within(report).getByRole("button", { name: /去配置/ }));

  expect(await screen.findByLabelText(/Endpoint/)).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).toBeNull();
});

/**
 * Uninstalling a Skill plugin a workflow binds names that workflow and its nodes before the
 * removal goes through, instead of letting the run fail later (ora-space/circus#1270).
 */
it("names the workflows that depend on a plugin before uninstalling it", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "skill",
    configuration: { state: "not_declared" },
  });
  state.skills.skills.push({
    id: "skill-release-notes",
    namespace: "local",
    name: "release-notes",
    description: "Writes release notes",
    source: {
      kind: "plugin",
      pluginId: "official/weather",
      origin: { kind: "official" },
    },
    availability: "available",
  });
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(/1 个工作流依赖待移除资产/),
  ).toBeVisible();
  expect(within(dialog).getByText("发布流程")).toBeVisible();
  expect(within(dialog).getByText(/用于：编写发布说明/)).toBeVisible();
  expect(within(dialog).getByText(/移除后这些工作流会缺依赖/)).toBeVisible();

  // The warning reports the impact; it does not take the decision away from the user.
  await user.click(within(dialog).getByRole("button", { name: "卸载" }));
  await waitFor(() => expect(state.installedPlugins).toHaveLength(0));
});

/**
 * However many workflows an uninstall breaks, their list scrolls inside one region between the
 * title and the buttons, so cancel and confirm stay reachable (ora-space/circus#2144).
 */
it("keeps the uninstall buttons outside the scrollable impact list", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "skill",
    configuration: { state: "not_declared" },
  });
  state.skills.skills.push({
    id: "skill-release-notes",
    namespace: "local",
    name: "release-notes",
    description: "Writes release notes",
    source: {
      kind: "plugin",
      pluginId: "official/weather",
      origin: { kind: "official" },
    },
    availability: "available",
  });
  for (let index = 1; index <= 30; index += 1) {
    seedImportedWorkflow(
      state,
      `workflow-${index}`,
      `发布流程 ${index}`,
      agentGraph({ skills: ["release-notes"] }),
    );
  }
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(/30 个工作流依赖待移除资产/),
  ).toBeVisible();
  const details = within(dialog).getByRole("region", { name: "移除影响详情" });
  expect(within(details).getByText("发布流程 1")).toBeVisible();
  expect(within(details).getByText("发布流程 30")).toBeVisible();
  // The overflowing list is keyboard-scrollable; the controls that decide the removal are not
  // inside it, so they never scroll out of view with the list.
  expect(details).toHaveAttribute("tabindex", "0");
  expect(
    within(details).queryByRole("checkbox", { name: /删除配置数据/ }),
  ).toBeNull();
  expect(within(details).queryByRole("button")).toBeNull();
  expect(within(dialog).getByRole("button", { name: "卸载" })).toBeEnabled();
  expect(within(dialog).getByRole("button", { name: "取消" })).toBeEnabled();
});

/** A plugin no workflow binds keeps the confirmation exactly as short as it was. */
it("leaves the uninstall confirmation unchanged when no workflow depends on it", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "skill",
    configuration: { state: "not_declared" },
  });
  seedImportedWorkflow(state, "workflow-1", "发布流程", agentGraph());
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  await waitFor(() =>
    expect(
      within(dialog).queryByText(/正在检查引用待移除资产的工作流/),
    ).toBeNull(),
  );
  expect(within(dialog).queryByText(/依赖待移除资产/)).toBeNull();
});

/** Uninstalling from the plugin detail page surfaces dependent workflows just like the manager. */
it("names affected workflows before uninstalling from the detail page", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithWorkflowPackage();
  state.availablePlugins[0] = { ...state.availablePlugins[0]!, kind: "mcp" };
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "mcp",
    configuration: { state: "not_declared" },
  });
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ mcps: ["official/weather"] }),
  );
  const originalGetWorkflow = handlers.getWorkflow!;
  let releaseWorkflow: (() => void) | undefined;
  vi.spyOn(handlers, "getWorkflow").mockImplementation(
    (req) =>
      new Promise((resolve) => {
        releaseWorkflow = () => {
          void Promise.resolve(originalGetWorkflow(req)).then(resolve);
        };
      }),
  );
  renderSettings(client);

  await user.click(await screen.findByText("Weather"));
  await user.click(await screen.findByRole("button", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(/正在检查引用待移除资产的工作流/),
  ).toBeVisible();
  expect(within(dialog).getByRole("button", { name: "卸载" })).toBeDisabled();

  await act(async () => {
    releaseWorkflow?.();
    await Promise.resolve();
  });

  expect(
    await within(dialog).findByText(/1 个工作流依赖待移除资产/),
  ).toBeVisible();
  expect(within(dialog).getByText("发布流程")).toBeVisible();
  expect(within(dialog).getByText(/用于：编写发布说明/)).toBeVisible();
  expect(within(dialog).getByRole("button", { name: "卸载" })).toBeEnabled();
});

/**
 * Even when a draft drops a Skill binding, an older published snapshot still executes against
 * it until republished, so uninstalling must still warn about that workflow.
 */
it("names workflows whose published snapshot still binds a removed plugin", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "skill",
    configuration: { state: "not_declared" },
  });
  state.skills.skills.push({
    id: "skill-release-notes",
    namespace: "local",
    name: "release-notes",
    description: "Writes release notes",
    source: {
      kind: "plugin",
      pluginId: "official/weather",
      origin: { kind: "official" },
    },
    availability: "available",
  });
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph(),
    agentGraph({ skills: ["release-notes"] }),
  );
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(/1 个工作流依赖待移除资产/),
  ).toBeVisible();
  expect(within(dialog).getByText("发布流程")).toBeVisible();
  expect(within(dialog).getByText(/用于：编写发布说明/)).toBeVisible();
});

/** The destructive confirm button waits while the dependency scan is still running. */
it("disables uninstall confirmation until the workflow impact check finishes", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "skill",
    configuration: { state: "not_declared" },
  });
  state.skills.skills.push({
    id: "skill-release-notes",
    namespace: "local",
    name: "release-notes",
    description: "Writes release notes",
    source: {
      kind: "plugin",
      pluginId: "official/weather",
      origin: { kind: "official" },
    },
    availability: "available",
  });
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  const originalGetWorkflow = handlers.getWorkflow!;
  let releaseWorkflow: (() => void) | undefined;
  vi.spyOn(handlers, "getWorkflow").mockImplementation(
    (req) =>
      new Promise((resolve) => {
        releaseWorkflow = () => {
          void Promise.resolve(originalGetWorkflow(req)).then(resolve);
        };
      }),
  );
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(/正在检查引用待移除资产的工作流/),
  ).toBeVisible();
  expect(within(dialog).getByRole("button", { name: "卸载" })).toBeDisabled();

  await act(async () => {
    releaseWorkflow?.();
    await Promise.resolve();
  });

  expect(
    await within(dialog).findByText(/1 个工作流依赖待移除资产/),
  ).toBeVisible();
  expect(within(dialog).getByRole("button", { name: "卸载" })).toBeEnabled();
});

/**
 * Stale cached workflow queries must not make an outdated "no dependents" result look final
 * while a background refetch is still resolving the current bindings.
 */
it("re-checks and disables uninstall confirmation while cached workflow data refreshes", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "skill",
    configuration: { state: "not_declared" },
  });
  state.skills.skills.push({
    id: "skill-release-notes",
    namespace: "local",
    name: "release-notes",
    description: "Writes release notes",
    source: {
      kind: "plugin",
      pluginId: "official/weather",
      origin: { kind: "official" },
    },
    availability: "available",
  });
  seedImportedWorkflow(state, "workflow-1", "发布流程", agentGraph());
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const firstDialog = await screen.findByRole("alertdialog");
  await waitFor(() =>
    expect(
      within(firstDialog).getByRole("button", { name: "卸载" }),
    ).toBeEnabled(),
  );
  expect(within(firstDialog).queryByText(/依赖待移除资产/)).toBeNull();
  await user.click(within(firstDialog).getByRole("button", { name: "取消" }));
  await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());

  state.workflows.workflows[0]!.draft.graph = agentGraph({
    skills: ["release-notes"],
  });
  const originalGetWorkflow = handlers.getWorkflow!;
  let releaseRefetch: (() => void) | undefined;
  vi.spyOn(handlers, "getWorkflow").mockImplementation(
    (req) =>
      new Promise((resolve) => {
        releaseRefetch = () => {
          void Promise.resolve(originalGetWorkflow(req)).then(resolve);
        };
      }),
  );

  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const secondDialog = await screen.findByRole("alertdialog");
  expect(
    await within(secondDialog).findByText(/正在检查引用待移除资产的工作流/),
  ).toBeVisible();
  expect(
    within(secondDialog).getByRole("button", { name: "卸载" }),
  ).toBeDisabled();
  expect(
    within(secondDialog).queryByText(/1 个工作流依赖待移除资产/),
  ).toBeNull();

  await act(async () => {
    releaseRefetch?.();
    await Promise.resolve();
  });

  expect(
    await within(secondDialog).findByText(/1 个工作流依赖待移除资产/),
  ).toBeVisible();
  expect(
    within(secondDialog).getByRole("button", { name: "卸载" }),
  ).toBeEnabled();
});

/** If the workflow catalog cannot be read, the dialog warns clearly and lets the user decide. */
it("allows uninstall with an explicit warning when workflow catalogs fail to load", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "skill",
    configuration: { state: "not_declared" },
  });
  state.skills.skills.push({
    id: "skill-release-notes",
    namespace: "local",
    name: "release-notes",
    description: "Writes release notes",
    source: {
      kind: "plugin",
      pluginId: "official/weather",
      origin: { kind: "official" },
    },
    availability: "available",
  });
  vi.spyOn(handlers, "listWorkflows").mockRejectedValue(
    new Error("workflows unavailable"),
  );
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(
      /无法读取工作流或资产目录，暂时无法确认移除影响；现在移除会跳过这项检查/,
    ),
  ).toBeVisible();
  expect(within(dialog).queryByText(/无法读取工作流库/)).toBeNull();
  expect(within(dialog).getByRole("button", { name: "卸载" })).toBeEnabled();
});

/** A single unreadable workflow draft must not suppress confirmed dependents on sibling workflows. */
it("keeps confirmed dependents visible when another workflow draft fails to load", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "skill",
    configuration: { state: "not_declared" },
  });
  state.skills.skills.push({
    id: "skill-release-notes",
    namespace: "local",
    name: "release-notes",
    description: "Writes release notes",
    source: {
      kind: "plugin",
      pluginId: "official/weather",
      origin: { kind: "official" },
    },
    availability: "available",
  });
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  seedImportedWorkflow(state, "workflow-2", "不可读流程", agentGraph());
  const originalGetWorkflow = handlers.getWorkflow!;
  vi.spyOn(handlers, "getWorkflow").mockImplementation((req) =>
    req.workflowId === "workflow-2"
      ? Promise.reject(new Error("draft unavailable"))
      : originalGetWorkflow(req),
  );
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(/1 个工作流依赖待移除资产/),
  ).toBeVisible();
  expect(within(dialog).getByText("发布流程")).toBeVisible();
  expect(
    within(dialog).getByText(/1 个工作流的图无法读取，未能确认它们的依赖/),
  ).toBeVisible();
});

/** When the target plugin owns no bindable Skill or MCP, scanning avoids fetching any draft. */
it("skips fetching workflow drafts when the removed plugin owns no Skill or MCP targets", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "skill",
    configuration: { state: "not_declared" },
  });
  seedImportedWorkflow(state, "workflow-1", "发布流程", agentGraph());
  const getWorkflowSpy = vi.spyOn(handlers, "getWorkflow");
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  await waitFor(() =>
    expect(within(dialog).getByRole("button", { name: "卸载" })).toBeEnabled(),
  );
  expect(within(dialog).queryByText(/依赖待移除资产/)).toBeNull();
  expect(getWorkflowSpy).not.toHaveBeenCalled();
});

/**
 * A draft refetch that fails keeps the previous graph in the cache; presenting it as a checked
 * result would hide the bindings the failed read might carry, so the scan must report unreadable.
 */
it("does not reuse cached draft graphs when the refresh fails", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "skill",
    configuration: { state: "not_declared" },
  });
  state.skills.skills.push({
    id: "skill-release-notes",
    namespace: "local",
    name: "release-notes",
    description: "Writes release notes",
    source: {
      kind: "plugin",
      pluginId: "official/weather",
      origin: { kind: "official" },
    },
    availability: "available",
  });
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const firstDialog = await screen.findByRole("alertdialog");
  expect(
    await within(firstDialog).findByText(/1 个工作流依赖待移除资产/),
  ).toBeVisible();
  await user.click(within(firstDialog).getByRole("button", { name: "取消" }));
  await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());

  vi.spyOn(handlers, "getWorkflow").mockRejectedValue(
    new Error("draft unavailable"),
  );
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const secondDialog = await screen.findByRole("alertdialog");
  expect(
    await within(secondDialog).findByText(
      /1 个工作流的图无法读取，未能确认它们的依赖/,
    ),
  ).toBeVisible();
  expect(within(secondDialog).queryByText("发布流程")).toBeNull();
});

/** Composes workflow and Skill catalogs onto a Pack fixture so its documents can be checked. */
function packClientWithWorkflowPackage() {
  const { state: plugins } = clientWithPack();
  const state = {
    ...plugins,
    workflows: createWorkflowMemory(),
    skills: createSkillMemory(),
  };
  const handlers: TestHandlers = {
    ...createFixtureHandlers(state),
    ...workflowHandlers(state.workflows),
    ...skillHandlers(state.skills),
  };
  return { state, handlers, client: createTestClient(handlers) };
}

/** A Pack install that delivers documents reports them like a single-plugin install. */
it("reports workflow dependencies after a Pack install", async () => {
  const user = userEvent.setup();
  const { state, client } = packClientWithWorkflowPackage();
  state.installedWorkflows = [
    {
      state: "imported",
      pluginId: CORE_MEMBER_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["python-core-skill"] }),
  );
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "安装" }));

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("发布流程")).toBeVisible();
  expect(within(report).getByText(/1 项启用依赖尚未就绪/)).toBeVisible();
});

/** A Pack uninstall names the workflows its removable members still serve. */
it("names the workflows a Pack uninstall would break", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = packClientWithWorkflowPackage();
  state.installedPlugins = [
    packMember(CORE_MEMBER_ID),
    packMember(LINT_MEMBER_ID),
  ];
  seedInstalledPack(state, [
    {
      memberId: CORE_MEMBER_ID,
      versionAtInstall: "1.0.0",
      ownership: "managed_by_pack",
      state: { state: "expected_and_present" },
    },
    {
      memberId: LINT_MEMBER_ID,
      versionAtInstall: "1.0.0",
      ownership: "managed_by_pack",
      state: { state: "expected_and_present" },
    },
  ]);
  state.skills.skills.push({
    id: "skill-python-core",
    namespace: "local",
    name: "python-core-skill",
    description: "Pack-provided Skill",
    source: {
      kind: "plugin",
      pluginId: CORE_MEMBER_ID,
      origin: { kind: "official" },
    },
    availability: "available",
  });
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["python-core-skill"] }),
  );
  const originalGetWorkflow = handlers.getWorkflow!;
  let releaseWorkflow: (() => void) | undefined;
  vi.spyOn(handlers, "getWorkflow").mockImplementation(
    (req) =>
      new Promise((resolve) => {
        releaseWorkflow = () => {
          void Promise.resolve(originalGetWorkflow(req)).then(resolve);
        };
      }),
  );
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: /卸载集合包/ }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(/正在检查引用待移除资产的工作流/),
  ).toBeVisible();
  expect(
    within(dialog).getByRole("button", { name: /确认卸载|Uninstall/ }),
  ).toBeDisabled();

  await act(async () => {
    releaseWorkflow?.();
    await Promise.resolve();
  });

  expect(
    await within(dialog).findByText(/1 个工作流依赖待移除资产/),
  ).toBeVisible();
  expect(within(dialog).getByText("发布流程")).toBeVisible();
  expect(
    within(dialog).getByRole("button", { name: /确认卸载|Uninstall/ }),
  ).toBeEnabled();
});

/**
 * Uninstalling a workflow plugin keeps its copies as local user data; the confirmation dialog
 * disables confirm while loading, then lists surviving copies imported by that plugin.
 */
it("lists surviving imported workflows when uninstalling a workflow plugin from the manager", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "workflow",
    configuration: { state: "not_declared" },
  });
  seedImportedWorkflow(
    state,
    "workflow-1",
    "用户改名后的流程",
    agentGraph(),
    undefined,
    "official/weather",
  );
  seedImportedWorkflow(
    state,
    "workflow-local",
    "本地自建流程",
    agentGraph(),
    undefined,
    null,
  );
  const originalListWorkflows = handlers.listWorkflows!;
  let releaseList: (() => void) | undefined;
  vi.spyOn(handlers, "listWorkflows").mockImplementation(
    (req) =>
      new Promise((resolve) => {
        releaseList = () => {
          void Promise.resolve(originalListWorkflows(req)).then(resolve);
        };
      }),
  );
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(/正在检查该插件导入的工作流/),
  ).toBeVisible();
  expect(within(dialog).getByRole("button", { name: "卸载" })).toBeDisabled();

  await act(async () => {
    releaseList?.();
    await Promise.resolve();
  });

  expect(
    await within(dialog).findByText(/已导入的 1 个工作流会保留/),
  ).toBeVisible();
  expect(
    within(dialog).getByText(/继续留在你的工作流库中，可以照常编辑和运行/),
  ).toBeVisible();
  expect(within(dialog).getByText("用户改名后的流程")).toBeVisible();
  expect(within(dialog).queryByText("本地自建流程")).toBeNull();
  expect(within(dialog).getByRole("button", { name: "卸载" })).toBeEnabled();

  await user.click(within(dialog).getByRole("button", { name: "取消" }));
  await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());

  // When the user already deleted every copy imported by this plugin, no retention list shows.
  state.workflows.workflows = state.workflows.workflows.filter(
    (record) => record.workflow.id !== "workflow-1",
  );
  vi.spyOn(handlers, "listWorkflows").mockImplementation(originalListWorkflows);

  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const secondDialog = await screen.findByRole("alertdialog");
  await waitFor(() =>
    expect(
      within(secondDialog).getByRole("button", { name: "卸载" }),
    ).toBeEnabled(),
  );
  expect(within(secondDialog).queryByText(/工作流会保留/)).toBeNull();
});

/** Uninstalling a workflow plugin from its detail page runs the same retention check. */
it("lists surviving imported workflows when uninstalling a workflow plugin from the detail page", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithWorkflowPackage();
  state.availablePlugins[0] = {
    ...state.availablePlugins[0]!,
    kind: "workflow",
  };
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "workflow",
    configuration: { state: "not_declared" },
  });
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph(),
    undefined,
    "official/weather",
  );
  const originalListWorkflows = handlers.listWorkflows!;
  let releaseList: (() => void) | undefined;
  vi.spyOn(handlers, "listWorkflows").mockImplementation(
    (req) =>
      new Promise((resolve) => {
        releaseList = () => {
          void Promise.resolve(originalListWorkflows(req)).then(resolve);
        };
      }),
  );
  renderSettings(client);

  await user.click(await screen.findByText("Weather"));
  await user.click(await screen.findByRole("button", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(/正在检查该插件导入的工作流/),
  ).toBeVisible();
  expect(within(dialog).getByRole("button", { name: "卸载" })).toBeDisabled();

  await act(async () => {
    releaseList?.();
    await Promise.resolve();
  });

  expect(
    await within(dialog).findByText(/已导入的 1 个工作流会保留/),
  ).toBeVisible();
  expect(within(dialog).getByText("发布流程")).toBeVisible();
  expect(within(dialog).getByRole("button", { name: "卸载" })).toBeEnabled();
});

/**
 * A workflow plugin uninstall must never read an unreadable library as "no imported workflows":
 * the dialog names what stays unknown, keeps the confirmation available, and shows no list.
 */
it("warns that retained imported workflows are unknown when the library fails during a workflow plugin uninstall", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = clientWithWorkflowPackage();
  state.installedPlugins.push({
    ...weatherInstalled(),
    kind: "workflow",
    configuration: { state: "not_declared" },
  });
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph(),
    undefined,
    "official/weather",
  );
  vi.spyOn(handlers, "listWorkflows").mockRejectedValue(
    new Error("workflow library unavailable"),
  );
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /打开 weather 的菜单/ }),
  );
  await user.click(await screen.findByRole("menuitem", { name: "卸载" }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(
      /无法读取工作流库.*已导入的工作流都不会被删除/,
    ),
  ).toBeVisible();
  expect(within(dialog).queryByText(/工作流会保留/)).toBeNull();
  expect(within(dialog).getByRole("button", { name: "卸载" })).toBeEnabled();
});

/**
 * Pack uninstall lists surviving workflows from removable workflow members alongside any
 * Skill/MCP dependency warning, while excluding workflows owned by preserved members.
 */
it("lists removable workflow members' surviving copies alongside Pack dependency warnings", async () => {
  const user = userEvent.setup();
  const { state, handlers, client } = packClientWithWorkflowPackage();
  const getWorkflowAssetImpact = vi.fn(async () => ({
    runs: [
      {
        runId: "active-pack-run",
        name: "Pack active run",
        nodeTitles: ["Builder"],
      },
    ],
    unreadable: 0,
  }));
  handlers.getWorkflowAssetImpact = getWorkflowAssetImpact;
  const REMOVABLE_WORKFLOW_ID = "official/ora-space.workflow-removable";
  const PRESERVED_WORKFLOW_ID = "official/ora-space.workflow-preserved";
  state.installedPlugins = [
    packMember(CORE_MEMBER_ID),
    { ...packMember(REMOVABLE_WORKFLOW_ID), kind: "workflow" },
    { ...packMember(PRESERVED_WORKFLOW_ID), kind: "workflow" },
  ];
  seedInstalledPack(state, [
    {
      memberId: CORE_MEMBER_ID,
      versionAtInstall: "1.0.0",
      ownership: "managed_by_pack",
      state: { state: "expected_and_present" },
    },
    {
      memberId: REMOVABLE_WORKFLOW_ID,
      versionAtInstall: "1.0.0",
      ownership: "managed_by_pack",
      state: { state: "expected_and_present" },
    },
    {
      memberId: PRESERVED_WORKFLOW_ID,
      versionAtInstall: "1.0.0",
      ownership: "pre_existing",
      state: { state: "expected_and_present" },
    },
  ]);
  state.skills.skills.push({
    id: "skill-python-core",
    namespace: "local",
    name: "python-core-skill",
    description: "Pack-provided Skill",
    source: {
      kind: "plugin",
      pluginId: CORE_MEMBER_ID,
      origin: { kind: "official" },
    },
    availability: "available",
  });
  seedImportedWorkflow(
    state,
    "workflow-removable",
    "随包移除来源的工作流",
    agentGraph({ skills: ["python-core-skill"] }),
    undefined,
    REMOVABLE_WORKFLOW_ID,
  );
  seedImportedWorkflow(
    state,
    "workflow-preserved",
    "保留来源的工作流",
    agentGraph(),
    undefined,
    PRESERVED_WORKFLOW_ID,
  );
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: /卸载集合包/ }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    await within(dialog).findByText(/1 个工作流依赖待移除资产/),
  ).toBeVisible();
  expect(
    await within(dialog).findByText(/已导入的 1 个工作流会保留/),
  ).toBeVisible();
  expect(within(dialog).getAllByText("随包移除来源的工作流")).toHaveLength(2);
  expect(within(dialog).queryByText("保留来源的工作流")).toBeNull();
  expect(within(dialog).getByText("Pack active run · Builder")).toBeVisible();
  expect(getWorkflowAssetImpact).toHaveBeenCalledWith(
    { pluginIds: [], skillIds: ["skill-python-core"] },
    expect.anything(),
  );
});

/** A path picker that rejects surfaces an error toast without touching the backend. */
it("reports a path-picker failure when importing", async () => {
  const user = userEvent.setup();
  const { client } = clientWithWeather();
  const platform = createStubPlatform();
  platform.selectPath = vi.fn().mockRejectedValue(new Error("picker closed"));
  const errorToast = vi
    .spyOn(toast, "error")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client, platform);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /导入插件|Import plugin/ }),
  );

  await waitFor(() => expect(errorToast).toHaveBeenCalled());
  expect(errorToast.mock.calls[0]?.[0]).toEqual(
    expect.stringMatching(/无法选择插件文件|Unable to select a plugin file/),
  );
});

/** A registry entry's own brand mark is drawn as an inert image instead of the generic mark. */
it("renders the brand mark shipped with a marketplace plugin", async () => {
  const { client } = clientWithWeather(WEATHER_LOGO);
  const { container } = renderSettings(client);

  await screen.findByText("Weather");
  const logo = container.querySelector("img");
  expect(logo).toHaveAttribute("src", WEATHER_LOGO.url);
});

/** Plugins that ship no mark keep the row shape by falling back to the generic plug icon. */
it("falls back to the generic mark when a plugin ships no logo", async () => {
  const { client } = clientWithWeather();
  const { container } = renderSettings(client);

  await screen.findByText("Weather");
  expect(container.querySelector("img")).toBeNull();
});

/** The installed manager surfaces the logo carried by the installed package. */
it("renders the brand mark of an installed plugin in the manager", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather(WEATHER_LOGO);
  const { container } = renderSettings(client);

  await user.click(await screen.findByRole("button", { name: /安装|Install/ }));
  await waitFor(() => expect(state.installedPlugins).toHaveLength(1));
  await openManagePlugins(user);

  await screen.findByText("official/weather");
  expect(container.querySelector("img")).toHaveAttribute(
    "src",
    WEATHER_LOGO.url,
  );
  expect(
    screen.queryByRole("button", { name: /启动|Start/ }),
  ).not.toBeInTheDocument();
  expect(
    screen.queryByRole("button", { name: /停止|Stop/ }),
  ).not.toBeInTheDocument();
});

/** Installed plugins no longer expose start or stop, regardless of runtime. */
it("hides start and stop for stopped, starting, failed, and running plugins", async () => {
  const user = userEvent.setup();
  const state = createFixtureState();
  state.installedPlugins = [
    weatherInstalled(),
    { ...weatherInstalled(), id: "official/starting", runtime: "starting" },
    {
      ...weatherInstalled(),
      id: "official/failed",
      runtime: "failed",
      failureReason: "launch failed",
    },
    { ...weatherInstalled(), id: "official/running", runtime: "running" },
  ];
  renderSettings(createTestClient(createFixtureHandlers(state)));

  await openManagePlugins(user);
  await screen.findByText("official/weather");

  expect(
    screen.queryByRole("button", { name: /启动|Start/ }),
  ).not.toBeInTheDocument();
  expect(
    screen.queryByRole("button", { name: /启动中|Starting/ }),
  ).not.toBeInTheDocument();
  expect(
    screen.queryByRole("button", { name: /停止|Stop/ }),
  ).not.toBeInTheDocument();
});

/** Host-rendered fields preserve defaults and explicit boolean false through Save. */
it("configures declared plugin settings and keeps the editor open after save", async () => {
  const user = userEvent.setup();
  const state = createFixtureState();
  state.installedPlugins.push({
    ...weatherInstalled(),
    configuration: { state: "available", completeness: "incomplete" },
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
          order: 1n,
          default: null,
        },
        storedValue: null,
        effectiveValue: null,
        redacted: false,
        source: "absent",
        valueErrorCode: null,
      },
      {
        declaration: {
          id: "retries",
          title: "Retries",
          description: "Attempts",
          type: "number",
          required: false,
          order: null,
          default: 3,
        },
        storedValue: null,
        effectiveValue: 3,
        redacted: false,
        source: "default",
        valueErrorCode: null,
      },
      {
        declaration: {
          id: "enabled",
          title: "Enabled",
          description: "Use it",
          type: "boolean",
          required: false,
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
  const clientHandlers: TestHandlers = createFixtureHandlers(state);
  const client = createTestClient(clientHandlers);
  const save = vi.spyOn(client.plugin, "saveConfiguration");
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /配置|Configure/ }),
  );
  await user.type(await screen.findByLabelText(/Endpoint/), "https://api.test");
  expect(screen.getByLabelText(/Retries/)).toHaveValue("3");
  await user.selectOptions(screen.getByLabelText(/Enabled/), "false");
  await user.click(screen.getByRole("button", { name: /保存|Save/ }));

  await waitFor(() => expect(save).toHaveBeenCalledTimes(1));
  expect(save.mock.calls[0]?.[0].values).toEqual({
    endpoint: "https://api.test",
    enabled: false,
  });
  expect(await screen.findByText(/已保存|Saved/)).toBeInTheDocument();
  expect(screen.getByLabelText(/Endpoint/)).toHaveValue("https://api.test");
});

/** Resetting one persisted field removes its override instead of restoring the same stored draft. */
it("removes an existing stored override when one field is reset and saved", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithPluginConfiguration();
  const configuration = state.pluginConfigurations.get("official/weather");
  if (configuration === undefined)
    throw new Error("configuration fixture missing");
  configuration.settings[0] = {
    ...configuration.settings[0]!,
    storedValue: "https://old.test",
    effectiveValue: "https://old.test",
    source: "stored",
  };
  const save = vi.spyOn(client.plugin, "saveConfiguration");
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /配置|Configure/ }),
  );
  await user.click(
    await screen.findByRole("button", { name: /重置此项|Reset field/ }),
  );
  await user.click(screen.getByRole("button", { name: /保存|Save/ }));

  await waitFor(() => expect(save).toHaveBeenCalledTimes(1));
  expect(save.mock.calls[0]?.[0].values).toEqual({});
});

it("returns from configuration to the focused Installed tab with its search intact", async () => {
  const user = userEvent.setup();
  const { client } = clientWithPluginConfiguration();
  renderSettings(client);
  await openManagePlugins(user);
  await user.type(await screen.findByRole("textbox"), "weath");
  await user.click(
    await screen.findByRole("button", { name: /配置|Configure/ }),
  );
  const back = await screen.findByRole("button", { name: /已安装|Installed/ });
  back.focus();
  await user.keyboard("{Enter}");
  expect(
    await screen.findByRole("tab", {
      name: /已安装|Installed/,
      selected: true,
    }),
  ).toHaveFocus();
  expect(screen.getByRole("textbox")).toHaveValue("weath");
  await user.keyboard("{ArrowLeft}");
  expect(
    screen.getByRole("tab", { name: /插件市场|Marketplace/, selected: true }),
  ).toHaveFocus();
});

/** Back navigation cannot silently discard a local configuration draft. */
it("requires an explicit decision before leaving a dirty configuration editor", async () => {
  const user = userEvent.setup();
  const { client } = clientWithPluginConfiguration();
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /配置|Configure/ }),
  );
  await user.type(await screen.findByLabelText(/Endpoint/), "draft");
  await user.click(screen.getByRole("button", { name: /已安装|Installed/ }));

  const dialog = await screen.findByRole("alertdialog");
  expect(
    within(dialog).getByText(/保存配置更改|Save configuration changes/),
  ).toBeInTheDocument();
  await user.click(within(dialog).getByRole("button", { name: /取消|Cancel/ }));
  expect(screen.getByLabelText(/Endpoint/)).toHaveValue("draft");
});

/** A stale editor keeps its local input until the user reloads the latest save baseline. */
it("preserves a configuration draft when the declaration changes during save", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithPluginConfiguration();
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /配置|Configure/ }),
  );
  await user.type(await screen.findByLabelText(/Endpoint/), "draft");

  const latest = state.pluginConfigurations.get("official/weather");
  if (latest === undefined) throw new Error("configuration fixture missing");
  state.pluginConfigurations.set("official/weather", {
    ...latest,
    revision: 1n,
    declarationFingerprint: "declaration-2",
  });

  await user.click(screen.getByRole("button", { name: /保存|Save/ }));
  expect(
    await screen.findByText(
      /配置已在其他位置更新|Configuration changed elsewhere/,
    ),
  ).toBeInTheDocument();

  await user.click(screen.getByRole("button", { name: /重新加载|Reload/ }));
  await waitFor(() =>
    expect(screen.getByLabelText(/Endpoint/)).toHaveValue("draft"),
  );
});

/** Damaged storage needs a second confirmation before the recovery domain operation runs. */
it("confirms corrupt configuration recovery before replacing values", async () => {
  const user = userEvent.setup();
  const { client } = clientWithPluginConfiguration(true);
  const reset = vi.spyOn(client.plugin, "resetConfiguration");
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /配置|Configure/ }),
  );
  await user.click(
    await screen.findByRole("button", {
      name: /备份并恢复|Back up and recover/,
    }),
  );
  expect(reset).not.toHaveBeenCalled();

  const dialog = await screen.findByRole("alertdialog");
  await user.click(
    within(dialog).getByRole("button", {
      name: /备份并恢复|Back up and recover/,
    }),
  );

  await waitFor(() =>
    expect(reset).toHaveBeenCalledWith({
      pluginId: "official/weather",
      declarationFingerprint: "declaration-1",
      mode: "recover_corrupt",
    }),
  );
  expect(await screen.findByLabelText(/Endpoint/)).toBeInTheDocument();
});

/** Host-incompatible marketplace listings keep Install disabled and explain why. */
it("disables install for a host-incompatible marketplace plugin", async () => {
  const state = createFixtureState();
  state.availablePlugins.push({
    id: "official/rtk-ai.rtk",
    name: "rtk-ai.rtk",
    title: "RTK",
    kind: "hook",
    namespace: "official",
    sourceUrl: "https://github.com/ora-space/marketplace",
    origin: { kind: "official" },
    version: "0.1.0",
    description: "RTK command rewrite hook",
    logo: null,
    updateStatus: "not_installed",
    compatibility: "incompatible",
    reason:
      "this release supports x86_64-pc-windows-msvc but your host is x86_64-unknown-linux-gnu",
  });
  renderSettings(createTestClient(createFixtureHandlers(state)));

  expect(await screen.findByText("RTK")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: /安装|Install/ })).toBeDisabled();
  expect(
    screen.getByText(
      /this release supports x86_64-pc-windows-msvc but your host is x86_64-unknown-linux-gnu/,
    ),
  ).toBeInTheDocument();
});

/** A Hook package without Settings has no Configure action and surfaces its descriptor. */
it("shows hook descriptor fields and hides configure when settings are not declared", async () => {
  const user = userEvent.setup();
  const state = createFixtureState();
  state.installedPlugins.push(hookInstalled());
  renderSettings(createTestClient(createFixtureHandlers(state)));

  await openManagePlugins(user);
  expect(await screen.findByText("official/rtk-ai.rtk")).toBeInTheDocument();
  expect(
    screen.getByText(
      /0\.1\.0 · hook · stopped · assets\/rtk\.exe · claude-code, codex · x86_64-pc-windows-msvc/,
    ),
  ).toBeInTheDocument();
  expect(
    screen.queryByRole("button", { name: /配置|Configure/ }),
  ).not.toBeInTheDocument();
});

/** A Hook install discloses the program it will run before the request may carry the grant. */
it("discloses hook execution before installing a marketplace hook", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithHook();
  const installSpy = vi.spyOn(client.plugin, "install");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: /安装|Install/ }));

  const dialog = await screen.findByRole("alertdialog", {
    name: /执行.*包含的程序|Run the program bundled with/,
  });
  expect(dialog).toHaveTextContent(
    /此插件会执行包内程序，并可能读取或修改用户文件以及 Agent 配置文件|executes a program from its package/,
  );
  expect(installSpy).not.toHaveBeenCalled();

  await user.click(
    within(dialog).getByRole("button", { name: /安装并执行|Install and run/ }),
  );

  await waitFor(() => expect(installSpy).toHaveBeenCalledOnce());
  expect(installSpy.mock.calls[0]?.[0]).toEqual({
    pluginId: HOOK_ID,
    hookExecutionAcknowledged: true,
  });
  await waitFor(() => expect(state.hookLifecycleReports.size).toBe(1));
  // The confirmation is answered from the card, so it must not also open the detail page.
  expect(
    screen.getByRole("button", { name: /查看 RTK 的 README|View RTK README/ }),
  ).toBeInTheDocument();
});

/** An update re-runs `init`, so it asks for the grant again rather than reusing the install one. */
it("discloses hook execution again before updating an installed hook", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithHook("0.2.0");
  state.availablePlugins[0]!.updateStatus = "update_available";
  state.installedPlugins = [hookInstalled("0.1.0")];
  const updateSpy = vi.spyOn(client.plugin, "update");
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(await screen.findByRole("button", { name: /更新|Update/ }));

  const dialog = await screen.findByRole("alertdialog", {
    name: /执行.*包含的程序|Run the program bundled with/,
  });
  expect(updateSpy).not.toHaveBeenCalled();

  await user.click(
    within(dialog).getByRole("button", { name: /更新并执行|Update and run/ }),
  );

  await waitFor(() => expect(updateSpy).toHaveBeenCalledOnce());
  expect(updateSpy.mock.calls[0]?.[0]).toEqual({
    pluginId: HOOK_ID,
    hookExecutionAcknowledged: true,
  });
  expect(
    await screen.findByText(/本次会话已初始化|Initialized this session/),
  ).toBeInTheDocument();
});

/** With no result this session a Hook reads as unknown, and initializing it is an explicit act. */
it("shows an uninitialized hook and initializes it on request", async () => {
  const user = userEvent.setup();
  const { client } = clientWithInstalledHook();
  renderSettings(client);

  await openManagePlugins(user);
  expect(
    await screen.findByText(/本次会话未初始化|Not initialized this session/),
  ).toBeInTheDocument();

  await user.click(screen.getByRole("button", { name: /初始化|Initialize/ }));

  expect(
    await screen.findByText(/本次会话已初始化|Initialized this session/),
  ).toBeInTheDocument();
  expect(
    screen.getByText(/重启对应 Agent|restart the Agent/),
  ).toBeInTheDocument();
});

/** A failed initialization stays visible with its diagnostic and remains retryable by the user. */
it("keeps a failed hook initialization visible and retries it", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithInstalledHook();
  state.hookOutcome = {
    state: "failed",
    exitCode: 1,
    durationMs: 9,
    reason: "the command exited with code 1",
  };
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(screen.getByRole("button", { name: /初始化|Initialize/ }));

  expect(
    await screen.findByText(/初始化失败|Initialization failed/),
  ).toBeInTheDocument();
  expect(
    screen.getByText(/the command exited with code 1/),
  ).toBeInTheDocument();
  expect(state.installedPlugins).toHaveLength(1);

  state.hookOutcome = undefined;
  await user.click(screen.getByRole("button", { name: /初始化|Initialize/ }));

  expect(
    await screen.findByText(/本次会话已初始化|Initialized this session/),
  ).toBeInTheDocument();
});

/** Removing a Hook states what runs and what stays behind, and its confirmation is the grant. */
it("states the hook teardown before uninstalling and authorizes it once confirmed", async () => {
  const user = userEvent.setup();
  const { client } = clientWithInstalledHook();
  const uninstallSpy = vi.spyOn(client.plugin, "uninstall");
  renderSettings(client);

  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", {
      name: /打开 rtk-ai\.rtk 的菜单|Open the rtk-ai\.rtk menu/,
    }),
  );
  await user.click(
    await screen.findByRole("menuitem", { name: /卸载|Uninstall/ }),
  );

  const dialog = await screen.findByRole("alertdialog", {
    name: /卸载.*rtk-ai\.rtk|Uninstall rtk-ai\.rtk/,
  });
  expect(dialog).toHaveTextContent(
    /卸载会先执行该工具声明的反初始化命令|Uninstalling runs the tool's declared teardown/,
  );

  await user.click(
    within(dialog).getByRole("button", { name: /^卸载$|^Uninstall$/ }),
  );

  await waitFor(() => expect(uninstallSpy).toHaveBeenCalledOnce());
  expect(uninstallSpy.mock.calls[0]?.[0]).toEqual({
    pluginId: HOOK_ID,
    dataDisposition: "delete",
    hookExecutionAcknowledged: true,
  });
});

it("reveals clipped plugin tabs without scrolling the surrounding dialog", async () => {
  const user = userEvent.setup();
  const { client } = clientWithWeather();
  renderSettings(client);
  const market = await screen.findByRole("tab", {
    name: /插件市场|Marketplace/,
  });
  const sources = screen.getByRole("tab", { name: /市场源|Sources/ });
  const viewport = market.closest('[role="tablist"]')!.parentElement!;
  Object.defineProperties(viewport, {
    clientWidth: { value: 300 },
    scrollWidth: { value: 500 },
  });
  vi.spyOn(viewport, "getBoundingClientRect").mockReturnValue(
    new DOMRect(100, 0, 300, 50),
  );
  vi.spyOn(sources, "getBoundingClientRect").mockImplementation(
    () => new DOMRect(350 - viewport.scrollLeft, 0, 120, 42),
  );
  vi.spyOn(market, "getBoundingClientRect").mockImplementation(
    () => new DOMRect(190 - viewport.scrollLeft, 0, 120, 42),
  );
  viewport.scrollTop = 12;
  act(() => market.focus());
  await user.keyboard("{End}");
  expect(sources).toHaveFocus();
  expect(viewport.scrollLeft).toBe(160);
  expect(viewport.scrollTop).toBe(12);
  await user.click(market);
  expect(viewport.scrollLeft).toBe(0);
  expect(viewport.scrollTop).toBe(12);
});

it("switches plugin tabs by keyboard and keeps each search independent", async () => {
  const user = userEvent.setup();
  const { client } = clientWithWeather();
  renderSettings(client);
  const market = await screen.findByRole("tab", {
    name: /插件市场|Marketplace/,
    selected: true,
  });
  const search = () =>
    screen.getByRole("textbox", { name: /搜索插件|Search plugins/ });
  await user.type(search(), "weather");
  market.focus();
  await user.keyboard("{ArrowRight}");
  const installed = screen.getByRole("tab", {
    name: /已安装|Installed/,
    selected: true,
  });
  expect(installed).toHaveFocus();
  await user.type(search(), "local");
  installed.focus();
  await user.keyboard("{ArrowRight}");
  expect(
    screen.getByRole("tab", { name: /市场源|Sources/, selected: true }),
  ).toHaveFocus();
  expect(
    screen.getByRole("tabpanel", { name: /市场源|Sources/ }),
  ).toBeVisible();
  await user.keyboard("{Home}");
  expect(market).toHaveFocus();
  expect(search()).toHaveValue("weather");
  await user.click(installed);
  expect(search()).toHaveValue("local");
});

/** Clicking a marketplace card opens its README detail page rendered from the backend. */
it("opens the README page when a marketplace card is clicked", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  state.pluginReadmes.set(
    "official/weather",
    "# Weather\n\nLive forecasts every hour.",
  );
  renderSettings(client);

  await user.click(await screen.findByText("Weather"));

  expect(
    await screen.findByText("Live forecasts every hour."),
  ).toBeInTheDocument();
  expect(
    screen.getByRole("heading", { level: 1, name: "Weather" }),
  ).toBeInTheDocument();
});

/** One third-party Weather listing whose origin the host computed against its binding. */
function thirdPartyWeather(origin: AvailablePlugin["origin"]): AvailablePlugin {
  return {
    id: "marketplace.1a2b3c4d/weather",
    name: "weather",
    title: "Weather",
    kind: "agent",
    namespace: "marketplace.1a2b3c4d",
    sourceUrl: "https://github.com/obsismc/marketplace",
    origin,
    version: "1.2.0",
    description: "Weather plugin",
    logo: null,
    updateStatus: "not_installed",
    compatibility: "compatible",
  };
}

/** The detail info row names the official marketplace without offering a URL to copy. */
it("shows the official marketplace on an official plugin's detail page", async () => {
  const user = userEvent.setup();
  const { client } = clientWithWeather();
  renderSettings(client);

  await user.click(await screen.findByText("Weather"));

  expect(
    await screen.findByText(/来源市场|Source marketplace/),
  ).toBeInTheDocument();
  expect(
    screen.getByText(/Ora 官方市场|Ora official marketplace/),
  ).toBeInTheDocument();
  expect(
    screen.queryByRole("button", {
      name: /复制来源市场地址|Copy source marketplace URL/,
    }),
  ).not.toBeInTheDocument();
});

/** A third-party detail shows the full canonical URL with its scheme and copies it verbatim. */
it("shows and copies the full source URL on a third-party plugin's detail page", async () => {
  const user = userEvent.setup();
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
  const copied = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  const state = createFixtureState();
  state.installedPlugins = [];
  state.availablePlugins.push(
    thirdPartyWeather({
      kind: "marketplace",
      sourceUrl: "https://github.com/obsismc/marketplace",
      label: "obsismc/marketplace",
    }),
  );
  renderSettings(createTestClient(createFixtureHandlers(state)));

  await user.click(await screen.findByText("Weather"));

  expect(
    await screen.findByText("https://github.com/obsismc/marketplace"),
  ).toBeInTheDocument();
  await user.click(
    screen.getByRole("button", {
      name: /复制来源市场地址|Copy source marketplace URL/,
    }),
  );
  await waitFor(() =>
    expect(writeText).toHaveBeenCalledWith(
      "https://github.com/obsismc/marketplace",
    ),
  );
  await waitFor(() =>
    expect(copied).toHaveBeenCalledWith(
      expect.stringMatching(
        /已复制来源市场地址|Copied the source marketplace URL/,
      ),
    ),
  );
});

/** A clipboard denial surfaces as an error toast instead of an unhandled rejection. */
it("reports a failed source URL copy on the detail page", async () => {
  const user = userEvent.setup();
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: vi.fn().mockRejectedValue(new Error("denied")) },
  });
  const failed = vi
    .spyOn(toast, "error")
    .mockClear()
    .mockImplementation(() => "toast");
  const state = createFixtureState();
  state.installedPlugins = [];
  state.availablePlugins.push(
    thirdPartyWeather({
      kind: "marketplace",
      sourceUrl: "https://github.com/obsismc/marketplace",
      label: "obsismc/marketplace",
    }),
  );
  renderSettings(createTestClient(createFixtureHandlers(state)));

  await user.click(await screen.findByText("Weather"));
  await user.click(
    await screen.findByRole("button", {
      name: /复制来源市场地址|Copy source marketplace URL/,
    }),
  );

  await waitFor(() =>
    expect(failed).toHaveBeenCalledWith(
      expect.stringMatching(
        /复制来源市场地址失败|Failed to copy the source marketplace URL/,
      ),
    ),
  );
});

/** A listing whose source binding was lost hides the row instead of showing an empty URL. */
it("hides the source marketplace row when the origin carries no URL", async () => {
  const user = userEvent.setup();
  const state = createFixtureState();
  state.installedPlugins = [];
  state.availablePlugins.push(
    thirdPartyWeather({
      kind: "marketplace",
      sourceUrl: null,
      label: "marketplace",
    }),
  );
  renderSettings(createTestClient(createFixtureHandlers(state)));

  await user.click(await screen.findByText("Weather"));

  expect(
    await screen.findByText(/该插件没有提供 README|does not ship a README/),
  ).toBeInTheDocument();
  expect(
    screen.queryByText(/来源市场|Source marketplace/),
  ).not.toBeInTheDocument();
});

/** An uninstalled listing keeps the marketplace install command available on its detail page. */
it("installs an uninstalled plugin from its detail header", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  renderSettings(client);

  await user.click(await screen.findByText("Weather"));
  await user.click(await screen.findByRole("button", { name: /安装|Install/ }));

  await waitFor(() => expect(state.installedPlugins).toHaveLength(1));
  expect(
    await screen.findByRole("button", { name: /卸载|Uninstall/ }),
  ).toBeInTheDocument();
});

/** An older installed release exposes update, then changes to uninstall after refreshing. */
it("updates an outdated plugin from its detail header", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  state.availablePlugins[0]!.updateStatus = "update_available";
  state.installedPlugins.push({ ...weatherInstalled(), version: "1.1.0" });
  renderSettings(client);

  await user.click(await screen.findByText("Weather"));
  await user.click(await screen.findByRole("button", { name: /更新|Update/ }));

  await waitFor(() => expect(state.installedPlugins[0]?.version).toBe("1.2.0"));
  expect(
    await screen.findByRole("button", { name: /卸载|Uninstall/ }),
  ).toBeInTheDocument();
});

/** A current installed release uses the existing confirmation flow before uninstalling. */
it("uninstalls a current plugin from its detail header", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  state.installedPlugins.push(weatherInstalled());
  renderSettings(client);

  await user.click(await screen.findByText("Weather"));
  await user.click(
    await screen.findByRole("button", { name: /卸载|Uninstall/ }),
  );
  const dialog = await screen.findByRole("alertdialog");
  await user.click(
    within(dialog).getByRole("button", { name: /卸载|Uninstall/ }),
  );

  await waitFor(() => expect(state.installedPlugins).toHaveLength(0));
  expect(
    await screen.findByRole("button", { name: /安装|Install/ }),
  ).toBeInTheDocument();
});

/** The README page back button returns to the marketplace grid. */
it.each([/^返回$|^Back$/, /^插件市场$|^Marketplace$/])(
  "returns from the README page to the marketplace grid via %s",
  async (name) => {
    const user = userEvent.setup();
    const { state, client } = clientWithWeather();
    state.pluginReadmes.set("official/weather", "# Weather");
    renderSettings(client);

    await user.click(await screen.findByText("Weather"));
    await user.click(await screen.findByRole("button", { name }));

    expect(await screen.findByText("Weather plugin")).toBeInTheDocument();
  },
);

it("ignores held activation keys and returns to the filtered marketplace on a fresh press", async () => {
  const user = userEvent.setup();
  const { client } = clientWithWeather();
  renderSettings(client);

  const search = { name: /搜索插件|Search plugins/ };
  await user.type(await screen.findByRole("textbox", search), "weath");
  await user.click(await screen.findByText("Weather"));
  const back = await screen.findByRole("button", {
    name: /^返回$|^Back$/,
  });
  expect(back).toHaveFocus();
  expect(back.textContent).toBe("");
  expect(fireEvent.keyDown(back, { key: " ", repeat: true })).toBe(false);
  expect(fireEvent.keyDown(back, { key: "Enter", repeat: true })).toBe(false);
  await user.keyboard("{Enter}");
  expect(await screen.findByRole("textbox", search)).toHaveValue("weath");
  expect(await screen.findByText("Weather plugin")).toBeVisible();
});

/** A listing with no README still opens its detail page and explains the absence. */
it("shows an empty state when a listing publishes no README", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  state.pluginReadmes.delete("official/weather");
  renderSettings(client);

  await user.click(await screen.findByText("Weather"));

  expect(
    await screen.findByText(/该插件没有提供 README|does not ship a README/),
  ).toBeInTheDocument();
});

/** Marketplace descriptions stay on one line and ellipsize instead of wrapping. */
it("keeps marketplace descriptions to a single truncated line", async () => {
  const { client } = clientWithWeather();
  renderSettings(client);

  const description = await screen.findByText("Weather plugin");
  expect(description).toHaveClass("truncate");
  expect(description).not.toHaveClass("line-clamp-2");
});

/**
 * The rebuild outlives this page, so leaving it mid-sync and coming back must not restore a
 * button that looks ready: pressing it again would start a second rebuild.
 */
it("keeps the sync action disabled across leaving and reopening the page", async () => {
  const user = userEvent.setup();
  const { client, handlers } = clientWithWeather();
  let settle: (() => void) | undefined;
  vi.spyOn(handlers, "syncAvailablePlugins").mockImplementation(
    () =>
      new Promise((resolve) => {
        settle = () =>
          resolve({ updatedAt: 0n, plugins: [], failedSources: [] });
      }),
  );
  const view = renderSettings(client);

  await user.click(
    await screen.findByRole("button", {
      name: /同步插件市场|Sync plugin marketplace/,
    }),
  );
  await waitFor(() =>
    expect(
      screen.getByRole("button", {
        name: /同步插件市场|Sync plugin marketplace/,
      }),
    ).toBeDisabled(),
  );

  // Leaving the settings page tears the mutation down; the rebuild behind it keeps going.
  view.unmount();
  renderSettings(client);

  const reopened = await screen.findByRole("button", {
    name: /同步插件市场|Sync plugin marketplace/,
  });
  expect(reopened).toBeDisabled();

  await act(async () => {
    settle?.();
    await Promise.resolve();
  });

  await waitFor(() => expect(reopened).toBeEnabled());
});

/**
 * The host admits one marketplace rebuild at a time and discards the rest, so the Sync action
 * stands down while the host is refreshing on its own rather than letting a click be dropped.
 */
it("disables the sync action while the host is refreshing the marketplace", async () => {
  const { client } = clientWithWeather();
  renderSettings(client);

  const sync = await screen.findByRole("button", {
    name: /同步插件市场|Sync plugin marketplace/,
  });
  expect(sync).toBeEnabled();

  act(() => useMarketplaceSyncStore.getState().setHostRefreshing(true));

  await waitFor(() => expect(sync).toBeDisabled());
  expect(within(sync).getByText(/正在同步…|Syncing…/)).toBeInTheDocument();

  act(() => useMarketplaceSyncStore.getState().setHostRefreshing(false));

  await waitFor(() => expect(sync).toBeEnabled());
});

const WORKFLOW_PLUGIN_ID = "official/ora.cdase-workflow";

/** One marketplace listing for a Workflow package. */
function workflowListing(): AvailablePlugin {
  return {
    id: WORKFLOW_PLUGIN_ID,
    name: "ora.cdase-workflow",
    title: "CDase Workflow",
    kind: "workflow",
    namespace: "official",
    sourceUrl: "https://github.com/ora-space/marketplace",
    origin: { kind: "official" },
    version: "0.1.0",
    description: "Workflow package",
    logo: null,
    updateStatus: "not_installed",
    compatibility: "compatible",
  };
}

/** An installed Workflow package whose card owns the document retry action. */
function workflowInstalled(): InstalledPlugin {
  return {
    id: WORKFLOW_PLUGIN_ID,
    namespace: "official",
    name: "ora.cdase-workflow",
    displayName: "ora.cdase-workflow",
    version: "0.1.0",
    description: "Workflow package",
    homepage: null,
    license: null,
    origin: { kind: "official" },
    kind: "workflow",
    logo: null,
    installationValidity: { validity: "valid" },
    configuration: { state: "not_declared" },
    runtime: "stopped",
  };
}

/**
 * A marketplace install of a Workflow package reports the documents it imported.
 *
 * The install toast carries the counts, which is what tells the user why a document was skipped;
 * the workflow library is checked separately and would not explain it. The per-workflow dependency
 * report beside that toast is covered by the marketplace install cases above.
 */
it("reports the workflow documents a marketplace install imported", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedPlugins = [];
  state.availablePlugins = [workflowListing()];
  state.installedWorkflows = [
    {
      state: "imported",
      pluginId: WORKFLOW_PLUGIN_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "导入流程",
      version: "1.0.0",
    },
  ];
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: /安装|Install/ }));

  await waitFor(() => expect(successToast).toHaveBeenCalled());
  expect(successToast.mock.calls[0]?.[1]?.description).toMatch(
    /导入 1 个工作流文档|Imported 1 workflow document/,
  );
});

/**
 * The installed Workflow card retries the paths without a surviving copy, and shows what the retry
 * decided: existing copies are counts, a document that still fails is named with its reason.
 */
it("retries failed workflow document imports from the installed card", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedPlugins = [workflowInstalled()];
  state.availablePlugins = [];
  state.retriedWorkflows = [
    {
      state: "skipped_processed",
      pluginId: WORKFLOW_PLUGIN_ID,
      sourceFile: "assets/workflows/1.0.0.json",
    },
    {
      state: "failed",
      pluginId: WORKFLOW_PLUGIN_ID,
      sourceFile: "assets/workflows/2.0.0.json",
      reason: "document is not valid JSON",
    },
  ];
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);
  await openManagePlugins(user);

  await user.click(
    await screen.findByRole("button", {
      name: /重试导入未导入的文档|Retry importing the missing documents/,
    }),
  );

  // Nothing was delivered and a document still fails, so the retry must not headline as success.
  await waitFor(() => expect(warningToast).toHaveBeenCalled());
  expect(warningToast.mock.calls[0]?.[0]).toMatch(
    /部分工作流文档仍未导入|Some workflow documents are still not imported/,
  );
  expect(warningToast.mock.calls[0]?.[1]?.description).toMatch(
    /已有副本|already have a copy/,
  );
  expect(warningToast.mock.calls[0]?.[1]?.description).toMatch(
    /导入失败|failed to import/,
  );
  const report = await screen.findByRole("dialog");
  expect(
    within(report).getByText("assets/workflows/2.0.0.json"),
  ).toBeInTheDocument();
  expect(
    within(report).getByText("document is not valid JSON"),
  ).toBeInTheDocument();
});

/**
 * An install whose documents all hit a name conflict must not headline as a plain success.
 *
 * The toast names the conflict count and the report opens with the colliding workflow, because the
 * user has to know which document to free before the import can succeed.
 */
it("reports a marketplace install that delivered no document as a non-success", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedPlugins = [];
  state.availablePlugins = [workflowListing()];
  state.installedWorkflows = [
    {
      state: "skipped_conflict",
      pluginId: WORKFLOW_PLUGIN_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      name: "导入流程",
      knownConflict: false,
    },
  ];
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: /安装|Install/ }));

  await waitFor(() => expect(warningToast).toHaveBeenCalled());
  expect(successToast).not.toHaveBeenCalled();
  expect(warningToast.mock.calls[0]?.[0]).toMatch(
    /插件已安装，但工作流未导入|Plugin installed, but its workflows were not imported/,
  );
  expect(warningToast.mock.calls[0]?.[1]?.description).toMatch(
    /同名冲突未导入|name conflict/,
  );
  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("assets/workflows/1.0.0.json")).toBeVisible();
  expect(within(report).getByText(/导入流程/)).toBeVisible();
  expect(
    within(report).getByText(
      /重试导入未导入的文档|Retry importing the missing documents/,
    ),
  ).toBeVisible();
});

/**
 * An upgrade re-reports a conflict the record already carried as a neutral count, not a failure.
 *
 * Opening the report on every upgrade would turn a known conflict into a recurring alarm, so the
 * dialog has to stay closed while the toast still admits the document was not imported.
 */
it("reports an upgrade's known conflict as a neutral count without opening the report", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.availablePlugins[0]!.updateStatus = "update_available";
  state.installedPlugins.push({ ...weatherInstalled(), version: "1.1.0" });
  state.updatedWorkflows = [
    {
      state: "skipped_conflict",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/1.0.0.json",
      name: "发布流程",
      knownConflict: true,
    },
  ];
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "更新" }));

  await waitFor(() => expect(successToast).toHaveBeenCalled());
  expect(warningToast).not.toHaveBeenCalled();
  expect(successToast.mock.calls[0]?.[1]?.description).toMatch(
    /仍因同名冲突未导入|still not imported because of a name conflict/,
  );
  expect(screen.queryByRole("dialog")).toBeNull();
});

/**
 * An upgrade keeps a copy the user deleted and says so neutrally.
 *
 * The deletion is the user's own earlier choice, so it must neither fail the upgrade nor read as
 * the "already handled" line that hid the recovery path in 0.6.0.
 */
it("reports an upgrade's deleted copy as a neutral count", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.availablePlugins[0]!.updateStatus = "update_available";
  state.installedPlugins.push({ ...weatherInstalled(), version: "1.1.0" });
  state.updatedWorkflows = [
    {
      state: "skipped_deleted_copy",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/1.0.0.json",
    },
  ];
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "更新" }));

  await waitFor(() => expect(successToast).toHaveBeenCalled());
  expect(warningToast).not.toHaveBeenCalled();
  expect(successToast.mock.calls[0]?.[1]?.description).toMatch(
    /副本已删除，卸载后重装可恢复|copy(ies) deleted/,
  );
  expect(successToast.mock.calls[0]?.[1]?.description).not.toMatch(
    /此前已处理|already handled/,
  );
  expect(screen.queryByRole("dialog")).toBeNull();
});

/**
 * A Pack conflict report names each conflicting member even when members ship the same path,
 * and clicking an entry opens that member's installed plugin card where the retry action lives.
 */
it("attributes Pack workflow conflicts to each member and navigates to its installed card", async () => {
  const user = userEvent.setup();
  const { state, client } = packClientWithWorkflowPackage();
  const WORKFLOW_A_ID = "official/ora-space.workflow-a";
  const WORKFLOW_B_ID = "official/ora-space.workflow-b";
  state.packMemberPlugins.set(PACK_ID, [
    { ...packMember(WORKFLOW_A_ID), kind: "workflow" },
    { ...packMember(WORKFLOW_B_ID), kind: "workflow" },
  ]);
  state.installedWorkflows = [
    {
      state: "skipped_conflict",
      pluginId: WORKFLOW_A_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      name: "发布流程",
      knownConflict: false,
    },
    {
      state: "skipped_conflict",
      pluginId: WORKFLOW_B_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      name: "回归流程",
      knownConflict: false,
    },
  ];
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "安装" }));

  await waitFor(() => expect(warningToast).toHaveBeenCalled());
  expect(successToast).not.toHaveBeenCalled();
  expect(warningToast.mock.calls[0]?.[0]).toMatch(
    /集合包已安装，但工作流未导入/,
  );

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("2 份未导入")).toBeVisible();
  expect(within(report).getByText(WORKFLOW_A_ID)).toBeVisible();
  expect(within(report).getByText(WORKFLOW_B_ID)).toBeVisible();
  expect(within(report).getByText(/发布流程/)).toBeVisible();
  expect(within(report).getByText(/回归流程/)).toBeVisible();

  await user.click(
    within(report).getByRole("button", {
      name: `查看 ${WORKFLOW_B_ID} 的已安装卡片`,
    }),
  );

  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(screen.getByRole("textbox", { name: "搜索插件" })).toHaveValue(
    WORKFLOW_B_ID,
  );
  expect(screen.getByText(WORKFLOW_B_ID)).toBeVisible();
  expect(screen.queryByText(WORKFLOW_A_ID)).toBeNull();
  expect(
    screen.getByRole("button", { name: "重试导入未导入的文档" }),
  ).toBeVisible();
});

/**
 * A Pack whose members both fail under the same package path names each member in the refused
 * list, so the user can tell which installed member to inspect.
 */
it("names each Pack member on failed workflow documents that share a path", async () => {
  const user = userEvent.setup();
  const { state, client } = packClientWithWorkflowPackage();
  const WORKFLOW_A_ID = "official/ora-space.workflow-a";
  const WORKFLOW_B_ID = "official/ora-space.workflow-b";
  state.packMemberPlugins.set(PACK_ID, [
    { ...packMember(WORKFLOW_A_ID), kind: "workflow" },
    { ...packMember(WORKFLOW_B_ID), kind: "workflow" },
  ]);
  state.installedWorkflows = [
    {
      state: "failed",
      pluginId: WORKFLOW_A_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      reason: "document is not valid JSON",
    },
    {
      state: "failed",
      pluginId: WORKFLOW_B_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      reason: "workflow graph is invalid",
    },
  ];
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "安装" }));

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("2 个文档未导入")).toBeVisible();
  const refused = within(report).getByRole("region", {
    name: "2 个文档未导入",
  });
  const rows = within(refused).getAllByRole("listitem");
  expect(rows).toHaveLength(2);
  for (const [memberId, reason] of [
    [WORKFLOW_A_ID, "document is not valid JSON"],
    [WORKFLOW_B_ID, "workflow graph is invalid"],
  ] as const) {
    const row = within(refused).getByText(memberId).closest("li");
    expect(row).not.toBeNull();
    const entry = within(row!);
    expect(entry.getByText(memberId)).toBeVisible();
    expect(entry.getByText("assets/workflows/1.0.0.json")).toBeVisible();
    expect(entry.getByText(reason)).toBeVisible();
  }
});

/**
 * A single Workflow package's refused document is not a Pack member: the report header already
 * names the package, so its entry names only the package path and the reason.
 */
it("does not show a member id on a single Workflow package's refused document", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedPlugins = [];
  state.availablePlugins = [workflowListing()];
  state.installedWorkflows = [
    {
      state: "failed",
      pluginId: WORKFLOW_PLUGIN_ID,
      sourceFile: "assets/workflows/2.0.0.json",
      reason: "document is not valid JSON",
    },
  ];
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: /安装|Install/ }));

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("1 个文档未导入")).toBeVisible();
  const refused = within(report).getByRole("region", {
    name: "1 个文档未导入",
  });
  expect(within(refused).getAllByRole("listitem")).toHaveLength(1);
  const row = within(refused)
    .getByText("assets/workflows/2.0.0.json")
    .closest("li");
  expect(row).not.toBeNull();
  expect(within(row!).getByText("document is not valid JSON")).toBeVisible();
  expect(within(row!).queryByText(WORKFLOW_PLUGIN_ID)).toBeNull();
  // The dialog header still identifies the package that refused the document.
  expect(within(report).getByText(WORKFLOW_PLUGIN_ID)).toBeVisible();
});

/**
 * A Pack reinstall revisits its skipped members inside their running cycle: a surviving copy is
 * the normal answer there, so it stays out of the document summary, the warning Toast, and the
 * report instead of making a plain success look like document news.
 */
it("keeps a Pack reinstall silent when a skipped member's surviving copy is unchanged", async () => {
  const user = userEvent.setup();
  const { state, client } = packClientWithWorkflowPackage();
  const member = { ...packMember(CORE_MEMBER_ID), kind: "workflow" as const };
  state.packMemberPlugins.set(PACK_ID, [member]);
  state.installedPlugins = [member];
  state.installedWorkflows = [
    {
      state: "skipped_processed",
      pluginId: CORE_MEMBER_ID,
      sourceFile: "assets/workflows/1.0.0.json",
    },
  ];
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  const errorToast = vi
    .spyOn(toast, "error")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "安装" }));

  await waitFor(() => expect(successToast).toHaveBeenCalled());
  expect(successToast.mock.calls[0]?.[0]).toMatch(/集合包安装完成/);
  const description = successToast.mock.calls[0]?.[1]?.description;
  expect(description).toMatch(/跳过 1 个已存在成员/);
  expect(description).not.toMatch(/已有副本|already have a copy/);
  expect(warningToast).not.toHaveBeenCalled();
  expect(errorToast).not.toHaveBeenCalled();
  expect(screen.queryByRole("dialog")).toBeNull();
});

/**
 * A skipped member's unrecorded document imports on a Pack reinstall: it joins the ordinary
 * install summary and dependency report, while a surviving copy beside it stays silent.
 */
it("imports a skipped member's unrecorded document on a Pack reinstall and opens its report", async () => {
  const user = userEvent.setup();
  const { state, client } = packClientWithWorkflowPackage();
  const member = { ...packMember(CORE_MEMBER_ID), kind: "workflow" as const };
  state.packMemberPlugins.set(PACK_ID, [member]);
  state.installedPlugins = [member];
  state.installedWorkflows = [
    {
      state: "skipped_processed",
      pluginId: CORE_MEMBER_ID,
      sourceFile: "assets/workflows/1.0.0.json",
    },
    {
      state: "imported",
      pluginId: CORE_MEMBER_ID,
      sourceFile: "assets/workflows/3.0.0.json",
      workflowId: "workflow-legacy",
      name: "遗留流程",
      version: "3.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-legacy",
    "遗留流程",
    agentGraph({ skills: [] }),
  );
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "安装" }));

  await waitFor(() => expect(successToast).toHaveBeenCalled());
  const description = successToast.mock.calls[0]?.[1]?.description;
  expect(description).toMatch(/导入 1 个工作流文档/);
  expect(description).not.toMatch(/已有副本|already have a copy/);
  expect(warningToast).not.toHaveBeenCalled();
  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("遗留流程")).toBeVisible();
});

/**
 * A skipped member whose conflict still blocks its document is news on a Pack install even when
 * the conflict was already known: it follows the install trigger's warning Toast and report, not
 * an upgrade's neutral summary.
 */
it("reports a skipped member's remaining name conflict through the Pack install warning and report", async () => {
  const user = userEvent.setup();
  const { state, client } = packClientWithWorkflowPackage();
  const member = { ...packMember(CORE_MEMBER_ID), kind: "workflow" as const };
  state.packMemberPlugins.set(PACK_ID, [member]);
  state.installedPlugins = [member];
  state.installedWorkflows = [
    {
      state: "skipped_conflict",
      pluginId: CORE_MEMBER_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      name: "发布流程",
      knownConflict: true,
    },
  ];
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "安装" }));

  await waitFor(() => expect(warningToast).toHaveBeenCalled());
  expect(successToast).not.toHaveBeenCalled();
  expect(warningToast.mock.calls[0]?.[0]).toMatch(
    /集合包已安装，但工作流未导入/,
  );
  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("1 份未导入")).toBeVisible();
  expect(within(report).getByText(CORE_MEMBER_ID)).toBeVisible();
  expect(
    within(report).getByText(/与现有工作流「发布流程」同名（仍未解决）/),
  ).toBeVisible();
});

/**
 * A deleted copy of a skipped member is not revived by retrying the Pack. When nothing new was
 * imported and only such deleted copies remain, the success Toast names the working recovery:
 * uninstall the member itself and reinstall it, not a vague pack success or a card retry.
 */
it("explains that a skipped Pack member's deleted copy needs that member uninstalled and reinstalled", async () => {
  const user = userEvent.setup();
  const { state, client } = packClientWithWorkflowPackage();
  const member = { ...packMember(CORE_MEMBER_ID), kind: "workflow" as const };
  state.packMemberPlugins.set(PACK_ID, [member]);
  state.installedPlugins = [member];
  state.installedWorkflows = [
    {
      state: "skipped_processed",
      pluginId: CORE_MEMBER_ID,
      sourceFile: "assets/workflows/1.0.0.json",
    },
    {
      state: "skipped_deleted_copy",
      pluginId: CORE_MEMBER_ID,
      sourceFile: "assets/workflows/deleted.json",
    },
  ];
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "安装" }));

  await waitFor(() => expect(successToast).toHaveBeenCalled());
  const description = successToast.mock.calls[0]?.[1]?.description;
  expect(description).toContain(
    "已跳过成员的工作流副本已被删除，如需恢复请先卸载对应成员再重装",
  );
  expect(description).not.toMatch(/卸载后重装可恢复/);
  expect(warningToast).not.toHaveBeenCalled();
  expect(screen.queryByRole("dialog")).toBeNull();
});

/**
 * When the report opens for another reason, a skipped member's deleted copy is still listed with
 * the member reinstall recovery rather than the ordinary package reinstall hint.
 */
it("uses the member reinstall guidance for a skipped member's deleted copy when the Pack report opens", async () => {
  const user = userEvent.setup();
  const { state, client } = packClientWithWorkflowPackage();
  const member = { ...packMember(CORE_MEMBER_ID), kind: "workflow" as const };
  state.packMemberPlugins.set(PACK_ID, [member]);
  state.installedPlugins = [member];
  state.installedWorkflows = [
    {
      state: "skipped_conflict",
      pluginId: CORE_MEMBER_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      name: "发布流程",
      knownConflict: true,
    },
    {
      state: "skipped_deleted_copy",
      pluginId: CORE_MEMBER_ID,
      sourceFile: "assets/workflows/deleted.json",
    },
  ];
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "安装" }));

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("2 份未导入")).toBeVisible();
  expect(
    within(report).getByText("副本已删除，如需恢复请先卸载对应成员再重装"),
  ).toBeVisible();
  expect(within(report).queryByText("副本已删除，卸载后重装可恢复")).toBeNull();
  expect(warningToast.mock.calls[0]?.[1]?.description).toContain(
    "1 份已跳过成员的副本已删除，如需恢复请先卸载对应成员再重装",
  );
});

/**
 * A Pack has no InstalledPlugin, so its detail page stays on the install branch after the
 * install; the report and its member navigation must render there too, not only on the
 * installed branches a single plugin reaches.
 */
it("opens the member conflict report after installing a Pack from its detail page", async () => {
  const user = userEvent.setup();
  const { state, client } = packClientWithWorkflowPackage();
  const WORKFLOW_MEMBER_ID = "official/ora-space.workflow-a";
  state.pluginReadmes.set(PACK_ID, "# Python Extension Pack");
  state.packMemberPlugins.set(PACK_ID, [
    { ...packMember(WORKFLOW_MEMBER_ID), kind: "workflow" },
  ]);
  state.installedWorkflows = [
    {
      state: "skipped_conflict",
      pluginId: WORKFLOW_MEMBER_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      name: "发布流程",
      knownConflict: false,
    },
  ];
  renderSettings(client);

  await user.click(await screen.findByText("Python Extension Pack"));
  await user.click(await screen.findByRole("button", { name: "安装" }));

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("1 份未导入")).toBeVisible();
  expect(within(report).getByText(WORKFLOW_MEMBER_ID)).toBeVisible();
  expect(within(report).getByText(/发布流程/)).toBeVisible();

  await user.click(
    within(report).getByRole("button", {
      name: `查看 ${WORKFLOW_MEMBER_ID} 的已安装卡片`,
    }),
  );

  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(screen.getByRole("textbox", { name: "搜索插件" })).toHaveValue(
    WORKFLOW_MEMBER_ID,
  );
  expect(screen.getByText(WORKFLOW_MEMBER_ID)).toBeVisible();
  expect(
    screen.getByRole("button", { name: "重试导入未导入的文档" }),
  ).toBeVisible();
});

/**
 * Installs the Pack from its detail page and follows the report's link for `targetMemberId` into
 * the installed manager. Every other id is a Pack member too, so the list behind the jump holds
 * them all. Returns the manager's search box.
 */
async function jumpFromPackReport(
  user: ReturnType<typeof userEvent.setup>,
  targetMemberId: string,
  ...otherMemberIds: string[]
) {
  const { state, client } = packClientWithWorkflowPackage();
  state.pluginReadmes.set(PACK_ID, "# Python Extension Pack");
  state.packMemberPlugins.set(PACK_ID, [
    { ...packMember(targetMemberId), kind: "workflow" },
    ...otherMemberIds.map((id) => packMember(id)),
  ]);
  state.installedWorkflows = [
    {
      state: "skipped_conflict",
      pluginId: targetMemberId,
      sourceFile: "assets/workflows/1.0.0.json",
      name: "发布流程",
      knownConflict: false,
    },
  ];
  renderSettings(client);

  await user.click(await screen.findByText("Python Extension Pack"));
  await user.click(await screen.findByRole("button", { name: "安装" }));

  const report = await screen.findByRole("dialog");
  await user.click(
    within(report).getByRole("button", {
      name: `查看 ${targetMemberId} 的已安装卡片`,
    }),
  );
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  return screen.getByRole("textbox", { name: "搜索插件" });
}

/** The sibling fixture: one installed member whose id extends the target as a prefix. */
const PREFIX_MEMBER_ID = "official/ora-space.review";
const SIBLING_MEMBER_ID = `${PREFIX_MEMBER_ID}-v2`;

/**
 * A report jump names one canonical id, so the manager must not also reveal an installed sibling
 * whose id merely extends it as a prefix; clearing the box is the one action back to the full list.
 */
it("reveals only the target member's installed card when a sibling id extends it as a prefix", async () => {
  const user = userEvent.setup();
  const search = await jumpFromPackReport(
    user,
    PREFIX_MEMBER_ID,
    SIBLING_MEMBER_ID,
  );

  expect(search).toHaveValue(PREFIX_MEMBER_ID);
  expect(await screen.findByText(PREFIX_MEMBER_ID)).toBeVisible();
  expect(screen.queryByText(SIBLING_MEMBER_ID)).toBeNull();
  expect(
    screen.getByRole("button", { name: "重试导入未导入的文档" }),
  ).toBeVisible();

  await user.click(screen.getByRole("button", { name: "清除搜索" }));
  expect(search).toHaveValue("");
  expect(await screen.findByText(SIBLING_MEMBER_ID)).toBeVisible();
  expect(screen.getByText(PREFIX_MEMBER_ID)).toBeVisible();
});

/**
 * Editing the box after a jump abandons the exact locate for an ordinary search: retyping the
 * shared prefix lists both siblings again, and only them, because the list follows the typed text.
 */
it("returns to fuzzy search once the box is edited after a report jump", async () => {
  const user = userEvent.setup();
  const UNRELATED_MEMBER_ID = "official/ora-space.unrelated";
  const search = await jumpFromPackReport(
    user,
    PREFIX_MEMBER_ID,
    SIBLING_MEMBER_ID,
    UNRELATED_MEMBER_ID,
  );
  expect(screen.queryByText(SIBLING_MEMBER_ID)).toBeNull();

  await user.clear(search);
  expect(await screen.findByText(UNRELATED_MEMBER_ID)).toBeVisible();
  await user.type(search, PREFIX_MEMBER_ID);

  expect(search).toHaveValue(PREFIX_MEMBER_ID);
  expect(screen.getByText(PREFIX_MEMBER_ID)).toBeVisible();
  expect(screen.getByText(SIBLING_MEMBER_ID)).toBeVisible();
  expect(screen.queryByText(UNRELATED_MEMBER_ID)).not.toBeInTheDocument();
});

/**
 * Typing the prefix by hand keeps the fuzzy multi-field search: both siblings stay listed while a
 * member that does not match the text leaves the list.
 */
it("keeps fuzzy search when the prefix is typed into the installed-plugin search box", async () => {
  const user = userEvent.setup();
  const UNRELATED_MEMBER_ID = "official/ora-space.unrelated";
  const { state, client } = packClientWithWorkflowPackage();
  state.installedPlugins = [
    packMember(PREFIX_MEMBER_ID),
    packMember(SIBLING_MEMBER_ID),
    packMember(UNRELATED_MEMBER_ID),
  ];
  renderSettings(client);

  await openManagePlugins(user);
  expect(await screen.findByText(UNRELATED_MEMBER_ID)).toBeVisible();
  await user.type(
    screen.getByRole("textbox", { name: "搜索插件" }),
    PREFIX_MEMBER_ID,
  );

  expect(screen.getByText(PREFIX_MEMBER_ID)).toBeVisible();
  expect(screen.getByText(SIBLING_MEMBER_ID)).toBeVisible();
  expect(screen.queryByText(UNRELATED_MEMBER_ID)).not.toBeInTheDocument();
});

/** The clear button leaves with the text it cleared, so focus goes back to the box, not the body. */
it("returns focus to the search box when the clear button is used from the keyboard", async () => {
  const user = userEvent.setup();
  const search = await jumpFromPackReport(
    user,
    PREFIX_MEMBER_ID,
    SIBLING_MEMBER_ID,
  );

  const clear = screen.getByRole("button", { name: "清除搜索" });
  clear.focus();
  await user.keyboard("{Enter}");

  expect(search).toHaveValue("");
  expect(search).toHaveFocus();
  expect(await screen.findByText(SIBLING_MEMBER_ID)).toBeVisible();
});

/**
 * When an upgrade opens the report for a first conflict, sibling known conflicts are listed as
 * still unresolved while deleted copies stay out of the "not imported" section and its count.
 */
it("opens the report on an upgrade's first conflict, labels known ones as still unresolved, and excludes deleted copies", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.availablePlugins[0]!.updateStatus = "update_available";
  state.installedPlugins.push({ ...weatherInstalled(), version: "1.1.0" });
  state.updatedWorkflows = [
    {
      state: "skipped_conflict",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/1.0.0.json",
      name: "发布流程",
      knownConflict: false,
    },
    {
      state: "skipped_conflict",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/2.0.0.json",
      name: "回归流程",
      knownConflict: true,
    },
    {
      state: "skipped_deleted_copy",
      pluginId: "official/weather",
      sourceFile: "assets/workflows/deleted.json",
    },
  ];
  const warningToast = vi
    .spyOn(toast, "warning")
    .mockClear()
    .mockImplementation(() => "toast");
  const successToast = vi
    .spyOn(toast, "success")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);

  await user.click(await screen.findByRole("button", { name: "更新" }));

  await waitFor(() => expect(warningToast).toHaveBeenCalled());
  expect(successToast).not.toHaveBeenCalled();
  expect(warningToast.mock.calls[0]?.[1]?.description).toMatch(
    /1 份副本已删除，卸载后重装可恢复/,
  );

  const report = await screen.findByRole("dialog");
  // Two conflict items are listed while the deleted copy stays in the neutral toast summary only.
  expect(within(report).getByText("2 份未导入")).toBeVisible();
  expect(within(report).queryByText("3 份未导入")).toBeNull();
  expect(
    within(report).getByText("与现有工作流「发布流程」同名"),
  ).toBeVisible();
  expect(
    within(report).getByText("与现有工作流「回归流程」同名（仍未解决）"),
  ).toBeVisible();
  expect(within(report).queryByText(/此前已报告/)).toBeNull();
  expect(
    within(report).queryByText("assets/workflows/deleted.json"),
  ).toBeNull();
});

/**
 * Unlike an upgrade, a card retry keeps deleted copies inside the "not imported" section with their
 * reinstall recovery guidance.
 */
it("lists deleted copies with reinstall guidance in a card retry report", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.installedPlugins = [workflowInstalled()];
  state.availablePlugins = [];
  state.retriedWorkflows = [
    {
      state: "skipped_conflict",
      pluginId: WORKFLOW_PLUGIN_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      name: "发布流程",
      knownConflict: true,
    },
    {
      state: "skipped_deleted_copy",
      pluginId: WORKFLOW_PLUGIN_ID,
      sourceFile: "assets/workflows/deleted.json",
    },
  ];
  renderSettings(client);
  await openManagePlugins(user);

  await user.click(
    await screen.findByRole("button", { name: "重试导入未导入的文档" }),
  );

  const report = await screen.findByRole("dialog");
  expect(within(report).getByText("2 份未导入")).toBeVisible();
  expect(
    within(report).getByText("assets/workflows/deleted.json"),
  ).toBeVisible();
  expect(
    within(report).getByText("副本已删除，卸载后重装可恢复"),
  ).toBeVisible();
});

it("lists disabled missing Skills without a launch warning", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  state.importTarget = weatherInstalled();
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "workflow.json",
      workflowId: "wf-disabled",
      name: "禁用依赖",
      version: "1.0.0",
    },
  ];
  const graph = JSON.parse(agentGraph({ skills: ["missing"] }));
  graph.nodes[0].data.agentConfig.skills[0].enabled = false;
  seedImportedWorkflow(state, "wf-disabled", "禁用依赖", JSON.stringify(graph));
  renderSettings(client, platformPickingWorkflowPackage());
  const report = await openImportReport(user);
  expect(await within(report).findByText("已停用")).toBeVisible();
  expect(within(report).queryByText(/项启用依赖尚未就绪/)).toBeNull();
  expect(within(report).getByText(/仅检查 Ora 全局技能库/)).toBeVisible();
});

it.each(["closed", "saved", "failed"] as const)(
  "marks an ambiguous Skill and handles editor navigation (%s)",
  async (editorState) => {
    const user = userEvent.setup();
    const { state, client } = clientWithWorkflowPackage();
    state.importTarget = weatherInstalled();
    state.importedWorkflows = [
      {
        state: "imported",
        sourceFile: "workflow.json",
        workflowId: "wf-ambiguous",
        name: "同名依赖",
        version: "1.0.0",
      },
    ];
    state.skills.skills = [
      {
        id: "local-review",
        namespace: "local",
        name: "review",
        description: "",
        source: { kind: "local" },
        availability: "available",
      },
      {
        id: "plugin:official/review:review",
        namespace: "official/review",
        name: "review",
        description: "",
        source: {
          kind: "plugin",
          pluginId: "official/review",
          origin: { kind: "official" },
        },
        availability: "unavailable",
      },
    ];
    seedImportedWorkflow(
      state,
      "wf-ambiguous",
      "同名依赖",
      agentGraph({ skills: ["review"] }),
    );
    renderSettings(client, platformPickingWorkflowPackage());
    const report = await openImportReport(user);
    expect(await within(report).findByText("来源有歧义")).toBeVisible();
    expect(within(report).getByText(/1 项启用依赖尚未就绪/)).toBeVisible();
    const select = vi.fn(async (workflowId: string) => {
      if (editorState === "saved")
        useWorkflowEditorStore.getState().setSelectedWorkflowId(workflowId);
    });
    const unsupported = () => {
      throw new Error("Unexpected editor operation");
    };
    act(() => {
      useUiStore.setState({ settingsOpen: true, workflowEditorOpen: false });
      useWorkflowEditorStore.setState({
        selectedWorkflowId: editorState === "closed" ? null : "old-workflow",
      });
      useWorkflowEditorStore.getState().registerActions(
        editorState === "closed"
          ? null
          : {
              select,
              create: unsupported,
              copy: unsupported,
              rename: unsupported,
              delete: unsupported,
              openImport: unsupported,
              exportFile: unsupported,
              saveDraft: unsupported,
              leave: unsupported,
            },
      );
    });
    await user.click(
      within(report).getByRole("button", { name: "去编辑器指定来源" }),
    );
    if (editorState === "failed") {
      expect(select).toHaveBeenCalledWith("wf-ambiguous");
      expect(useUiStore.getState().settingsOpen).toBe(true);
      expect(useUiStore.getState().workflowEditorOpen).toBe(false);
      expect(useWorkflowEditorStore.getState().selectedWorkflowId).toBe(
        "old-workflow",
      );
      expect(report).toBeVisible();
    } else {
      expect(useUiStore.getState().settingsOpen).toBe(false);
      expect(useUiStore.getState().workflowEditorOpen).toBe(true);
      expect(useWorkflowEditorStore.getState().selectedWorkflowId).toBe(
        "wf-ambiguous",
      );
    }
    act(() => {
      useUiStore.getState().setWorkflowEditorOpen(false);
      useWorkflowEditorStore.getState().setSelectedWorkflowId(null);
      useWorkflowEditorStore.getState().registerActions(null);
    });
  },
);

/** Renders PluginsSettings with a controlled `detailPluginId` mirroring SettingsDialog navigation. */
function renderSettingsWithDetail(
  client: ContractsClient,
  initialDetailPluginId: string | null,
  options?: {
    onDetailClose?: ReturnType<typeof vi.fn<() => void>>;
    platform?: PlatformAdapter;
    clearOnDetailClose?: boolean;
    queryClient?: QueryClient;
  },
) {
  const onDetailClose = options?.onDetailClose ?? vi.fn<() => void>();
  const clearOnDetailClose = options?.clearOnDetailClose ?? true;
  const queryClient =
    options?.queryClient ??
    new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
  function Harness() {
    const [detailId, setDetailId] = useState<string | null>(
      initialDetailPluginId,
    );
    const installed = useInstalledPlugins();
    const available = useAvailablePlugins();
    return (
      <>
        <PluginsSettings
          detailPluginId={detailId}
          onDetailClose={() => {
            onDetailClose();
            if (clearOnDetailClose) {
              setDetailId(null);
            }
          }}
        />
        <output data-testid="source-plugin-query-status">
          {installed.status}/{available.status}
        </output>
        <output data-testid="source-plugin-fetch-status">
          {installed.fetchStatus}/{available.fetchStatus}
        </output>
      </>
    );
  }
  render(
    <QueryClientProvider client={queryClient}>
      <ContractsClientContext.Provider value={client}>
        <PlatformProvider adapter={options?.platform ?? createStubPlatform()}>
          <AppI18nProvider>
            <PluginOperationEventBridge />
            <Harness />
          </AppI18nProvider>
        </PlatformProvider>
      </ContractsClientContext.Provider>
    </QueryClientProvider>,
  );
  return { onDetailClose };
}

function localSkillInstalled(
  configuration: InstalledPlugin["configuration"] = { state: "not_declared" },
): InstalledPlugin {
  return {
    ...weatherInstalled(),
    id: "local/custom-skill",
    namespace: "local",
    name: "custom-skill",
    displayName: "Custom Local Skill",
    description: "Custom local skill",
    kind: "skill",
    origin: { kind: "local_archive" },
    configuration,
  };
}

it("opens the marketplace README view when jumping to a marketplace-visible source plugin", async () => {
  const { client } = clientWithWeather();
  const { onDetailClose } = renderSettingsWithDetail(
    client,
    "official/weather",
  );

  // README view displays the marketplace plugin details and stays open without falling back.
  expect(
    await screen.findByText(/official\/weather · 1\.2\.0 · agent/),
  ).toBeVisible();
  expect(
    screen.queryByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeNull();
  expect(onDetailClose).not.toHaveBeenCalled();
});

it("waits for the marketplace catalog before deciding whether to fall back to PluginManager", async () => {
  const { state, handlers } = clientWithWeather();
  state.installedPlugins = [weatherInstalled()];
  const originalListAvailable = handlers.listAvailablePlugins!;
  let resolveAvailable!: () => void;
  const availableGate = new Promise<void>((resolve) => {
    resolveAvailable = resolve;
  });
  const client = createTestClient({
    ...handlers,
    listAvailablePlugins: async (request, options) => {
      await availableGate;
      return originalListAvailable(request, options);
    },
  });

  const { onDetailClose } = renderSettingsWithDetail(
    client,
    "official/weather",
  );

  await waitFor(() =>
    expect(screen.getByTestId("source-plugin-query-status")).toHaveTextContent(
      /^success\/pending$/,
    ),
  );
  expect(
    screen.queryByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeNull();
  expect(onDetailClose).not.toHaveBeenCalled();

  await act(async () => resolveAvailable());

  expect(
    await screen.findByText(/official\/weather · 1\.2\.0 · agent/),
  ).toBeVisible();
  expect(
    screen.queryByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeNull();
  expect(onDetailClose).not.toHaveBeenCalled();
});

it("waits for a cached marketplace refetch before falling back to PluginManager", async () => {
  const { state, handlers } = clientWithWeather();
  state.installedPlugins = [weatherInstalled()];
  const originalListAvailable = handlers.listAvailablePlugins!;
  let resolveAvailable!: () => void;
  const availableGate = new Promise<void>((resolve) => {
    resolveAvailable = resolve;
  });
  const client = createTestClient({
    ...handlers,
    listAvailablePlugins: async (request, options) => {
      await availableGate;
      return originalListAvailable(request, options);
    },
  });
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  queryClient.setQueryData(pluginKeys.availablePlugins, {
    updatedAt: 0n,
    plugins: [],
    failedSources: [],
  });

  const { onDetailClose } = renderSettingsWithDetail(
    client,
    "official/weather",
    { queryClient },
  );

  await waitFor(() => {
    expect(screen.getByTestId("source-plugin-query-status")).toHaveTextContent(
      /^success\/success$/,
    );
    expect(screen.getByTestId("source-plugin-fetch-status")).toHaveTextContent(
      /^idle\/fetching$/,
    );
  });
  expect(
    screen.queryByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeNull();
  expect(onDetailClose).not.toHaveBeenCalled();

  await act(async () => resolveAvailable());

  expect(
    await screen.findByText(/official\/weather · 1\.2\.0 · agent/),
  ).toBeVisible();
  expect(
    screen.queryByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeNull();
  expect(onDetailClose).not.toHaveBeenCalled();
});

it("waits for a cached installed-plugin refetch before reporting a source plugin as missing", async () => {
  const infoSpy = vi.spyOn(toast, "info");
  const { state, handlers } = clientWithWeather();
  const localPlugin = localSkillInstalled();
  state.installedPlugins = [localPlugin];
  const originalListInstalled = handlers.listInstalledPlugins!;
  let resolveInstalled!: () => void;
  const installedGate = new Promise<void>((resolve) => {
    resolveInstalled = resolve;
  });
  const client = createTestClient({
    ...handlers,
    listInstalledPlugins: async (request, options) => {
      await installedGate;
      return originalListInstalled(request, options);
    },
  });
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  queryClient.setQueryData(pluginKeys.installedPlugins, []);

  const { onDetailClose } = renderSettingsWithDetail(client, localPlugin.id, {
    queryClient,
  });

  await waitFor(() => {
    expect(screen.getByTestId("source-plugin-query-status")).toHaveTextContent(
      /^success\/success$/,
    );
    expect(screen.getByTestId("source-plugin-fetch-status")).toHaveTextContent(
      /^fetching\/idle$/,
    );
  });
  expect(onDetailClose).not.toHaveBeenCalled();
  expect(infoSpy).not.toHaveBeenCalledWith(
    expect.stringMatching(/未找到来源插件|Source plugin not found/),
  );

  await act(async () => resolveInstalled());

  expect(
    await screen.findByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeVisible();
  expect(screen.getByText(localPlugin.displayName)).toBeVisible();
  expect(infoSpy).not.toHaveBeenCalledWith(
    expect.stringMatching(/未找到来源插件|Source plugin not found/),
  );
});

it.each<{ scenario: string; plugin: InstalledPlugin }>([
  {
    scenario: "hidden pack member",
    plugin: {
      ...weatherInstalled(),
      id: "official/hidden-pack-skill",
      name: "hidden-pack-skill",
      displayName: "Hidden Pack Skill",
      kind: "skill",
      origin: { kind: "official" },
    },
  },
  {
    scenario: "locally imported plugin",
    plugin: localSkillInstalled(),
  },
  {
    scenario: "removed-source plugin",
    plugin: {
      ...weatherInstalled(),
      id: "removed-org/legacy-skill",
      namespace: "removed-org",
      name: "legacy-skill",
      displayName: "Removed Source Skill",
      kind: "skill",
      origin: {
        kind: "marketplace",
        label: "removed-org/market",
        sourceUrl: "https://example.com/removed-org/market",
      },
    },
  },
])(
  "falls back to PluginManager located on the installed card for a $scenario",
  async ({ plugin }) => {
    const user = userEvent.setup();
    const { state, client } = clientWithWeather();
    state.installedPlugins = [weatherInstalled(), plugin];
    const { onDetailClose } = renderSettingsWithDetail(client, plugin.id);

    expect(
      await screen.findByRole("tabpanel", { name: /已安装|Installed/ }),
    ).toBeVisible();
    expect(
      screen.getByRole("textbox", { name: /搜索插件|Search plugins/ }),
    ).toHaveValue(plugin.id);
    expect(screen.getByText(plugin.displayName)).toBeVisible();
    expect(screen.queryByText(weatherInstalled().displayName)).toBeNull();
    await waitFor(() => expect(onDetailClose).toHaveBeenCalledTimes(1));

    // Navigating back returns to the marketplace.
    await user.click(screen.getByRole("tab", { name: /插件市场|Marketplace/ }));
    expect(
      await screen.findByRole("tabpanel", { name: /插件市场|Marketplace/ }),
    ).toBeVisible();
    expect(
      screen.queryByRole("tabpanel", { name: /已安装|Installed/ }),
    ).toBeNull();
  },
);

it("keeps the user in PluginManager without a not-found toast after uninstalling a located source plugin in place", async () => {
  const user = userEvent.setup();
  const infoSpy = vi.spyOn(toast, "info");
  const { state, client } = clientWithWorkflowPackage();
  const localPlugin = localSkillInstalled();
  state.installedPlugins = [weatherInstalled(), localPlugin];
  renderSettingsWithDetail(client, localPlugin.id);

  expect(
    await screen.findByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeVisible();
  expect(screen.getByText(localPlugin.displayName)).toBeVisible();

  await user.click(
    await screen.findByRole("button", {
      name: new RegExp(
        `打开 ${localPlugin.displayName} 的菜单|Open menu for ${localPlugin.displayName}`,
      ),
    }),
  );
  await user.click(
    await screen.findByRole("menuitem", { name: /^卸载$|^Uninstall$/ }),
  );
  const dialog = await screen.findByRole("alertdialog");
  await user.click(
    within(dialog).getByRole("button", { name: /^卸载$|^Uninstall$/ }),
  );

  await waitFor(() =>
    expect(screen.queryByText(localPlugin.displayName)).toBeNull(),
  );
  expect(
    screen.getByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeVisible();
  expect(infoSpy).not.toHaveBeenCalledWith(
    expect.stringMatching(/未找到来源插件|Source plugin not found/),
  );
});

it("does not toast not-found after in-place uninstall even when onDetailClose does not clear detailPluginId", async () => {
  const user = userEvent.setup();
  const infoSpy = vi.spyOn(toast, "info");
  const { state, client } = clientWithWorkflowPackage();
  const localPlugin = localSkillInstalled();
  state.installedPlugins = [weatherInstalled(), localPlugin];
  renderSettingsWithDetail(client, localPlugin.id, {
    clearOnDetailClose: false,
  });

  expect(
    await screen.findByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeVisible();
  await user.click(
    await screen.findByRole("button", {
      name: new RegExp(
        `打开 ${localPlugin.displayName} 的菜单|Open menu for ${localPlugin.displayName}`,
      ),
    }),
  );
  await user.click(
    await screen.findByRole("menuitem", { name: /^卸载$|^Uninstall$/ }),
  );
  const dialog = await screen.findByRole("alertdialog");
  await user.click(
    within(dialog).getByRole("button", { name: /^卸载$|^Uninstall$/ }),
  );

  await waitFor(() =>
    expect(screen.queryByText(localPlugin.displayName)).toBeNull(),
  );
  expect(
    screen.getByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeVisible();
  expect(infoSpy).not.toHaveBeenCalledWith(
    expect.stringMatching(/未找到来源插件|Source plugin not found/),
  );
});

it("opens the configuration editor when clicking Configure from a located source plugin card", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  const localPlugin = localSkillInstalled({
    state: "available",
    completeness: "complete",
  });
  state.installedPlugins = [weatherInstalled(), localPlugin];
  state.pluginConfigurations.set(localPlugin.id, {
    pluginId: localPlugin.id,
    schemaVersion: 1,
    revision: 1n,
    declarationFingerprint: "local-skill-config",
    settings: [
      {
        declaration: {
          id: "endpoint",
          title: "Endpoint",
          description: "Service URL",
          type: "string",
          required: false,
          order: null,
          default: null,
        },
        storedValue: "https://example.com",
        effectiveValue: "https://example.com",
        redacted: false,
        source: "stored",
        valueErrorCode: null,
      },
    ],
    summary: { state: "available", completeness: "complete" },
  });
  renderSettingsWithDetail(client, localPlugin.id);

  expect(
    await screen.findByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeVisible();
  await user.click(
    await screen.findByRole("button", { name: /配置|Configure/ }),
  );

  expect(await screen.findByLabelText("Endpoint")).toHaveValue(
    "https://example.com",
  );
  expect(
    screen.queryByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeNull();
});

it("applies a typed search filter after landing on a located source plugin card", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  const localPlugin = localSkillInstalled();
  state.installedPlugins = [weatherInstalled(), localPlugin];
  renderSettingsWithDetail(client, localPlugin.id);

  expect(
    await screen.findByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeVisible();
  const searchBox = screen.getByRole("textbox", {
    name: /搜索插件|Search plugins/,
  });
  expect(searchBox).toHaveValue(localPlugin.id);
  expect(screen.getByText(localPlugin.displayName)).toBeVisible();
  expect(screen.queryByText(weatherInstalled().displayName)).toBeNull();

  await user.clear(searchBox);
  await user.type(searchBox, "weather");

  expect(searchBox).toHaveValue("weather");
  expect(await screen.findByText(weatherInstalled().displayName)).toBeVisible();
  expect(screen.queryByText(localPlugin.displayName)).toBeNull();
});

it("resolves a missing workflow dependency to the marketplace search when imported from a located source plugin view", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWorkflowPackage();
  const localPlugin = localSkillInstalled();
  state.installedPlugins = [weatherInstalled(), localPlugin];
  state.importTarget = weatherInstalled();
  state.importedWorkflows = [
    {
      state: "imported",
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "发布流程",
      version: "1.0.0",
    },
  ];
  seedImportedWorkflow(
    state,
    "workflow-1",
    "发布流程",
    agentGraph({ skills: ["release-notes"] }),
  );
  renderSettingsWithDetail(client, localPlugin.id, {
    platform: platformPickingWorkflowPackage(),
  });

  expect(
    await screen.findByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeVisible();
  await user.click(
    await screen.findByRole("button", { name: /导入插件|Import plugin/ }),
  );
  const report = await screen.findByRole("dialog");
  await user.click(
    await within(report).findByRole("button", { name: /去安装|Install/ }),
  );

  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(
    await screen.findByRole("tabpanel", { name: /插件市场|Marketplace/ }),
  ).toBeVisible();
  expect(
    screen.getByRole("textbox", { name: /搜索插件|Search plugins/ }),
  ).toHaveValue("release-notes");
});

it.each([
  ["listInstalledPlugins", /^error\/success$/],
  ["listAvailablePlugins", /^success\/error$/],
] as const)(
  "does not toast not-found or drop the jump when %s fails",
  async (failingMethod, queryStatus) => {
    const infoSpy = vi.spyOn(toast, "info");
    const { handlers } = clientWithWeather();
    const client = createTestClient({
      ...handlers,
      [failingMethod]: async () => {
        throw new Error(`${failingMethod} failed`);
      },
    });
    const { onDetailClose } = renderSettingsWithDetail(
      client,
      "official/missing-plugin",
    );

    await waitFor(() =>
      expect(
        screen.getByTestId("source-plugin-query-status"),
      ).toHaveTextContent(queryStatus),
    );
    expect(
      screen.getByRole("tabpanel", { name: /插件市场|Marketplace/ }),
    ).toBeVisible();
    expect(onDetailClose).not.toHaveBeenCalled();
    expect(infoSpy).not.toHaveBeenCalledWith(
      expect.stringMatching(/未找到来源插件|Source plugin not found/),
    );
  },
);

it("notifies and stays on the marketplace when the source plugin is neither available nor installed", async () => {
  const infoSpy = vi.spyOn(toast, "info");
  const { client } = clientWithWeather();
  const { onDetailClose } = renderSettingsWithDetail(
    client,
    "official/missing-plugin",
  );

  await waitFor(() => expect(onDetailClose).toHaveBeenCalledTimes(1));
  expect(infoSpy).toHaveBeenCalledWith(
    expect.stringMatching(/未找到来源插件|Source plugin not found/),
  );
  expect(
    await screen.findByRole("tabpanel", { name: /插件市场|Marketplace/ }),
  ).toBeVisible();
  expect(
    screen.queryByRole("tabpanel", { name: /已安装|Installed/ }),
  ).toBeNull();
});

describe("replacing a missing local Skill after import", () => {
  const pluginReview: Skill = {
    id: "plugin:official/review:review",
    namespace: "official/review",
    name: "review",
    description: "",
    source: {
      kind: "plugin",
      pluginId: "official/review",
      origin: { kind: "official" },
    },
    availability: "available",
  };

  /** Opens the report of an import whose one workflow needs the local Skill `review`. */
  async function openReport(
    configure: (
      state: ReturnType<typeof clientWithWorkflowPackage>["state"],
    ) => void = () => undefined,
    configureHandlers?: (
      handlers: ReturnType<typeof clientWithWorkflowPackage>["handlers"],
    ) => void,
  ) {
    const user = userEvent.setup();
    const { state, handlers } = clientWithWorkflowPackage();
    state.importTarget = weatherInstalled();
    state.importedWorkflows = [
      {
        state: "imported",
        sourceFile: "workflow.json",
        workflowId: "wf-local",
        name: "本地依赖",
        version: "1.0.0",
      },
    ];
    state.skills.skills = [pluginReview];
    const graph = agentGraph({ skills: ["local:review"] });
    seedImportedWorkflow(state, "wf-local", "本地依赖", graph, graph);
    configure(state);
    configureHandlers?.(handlers);
    const client = createTestClient(handlers);
    renderSettings(client, platformPickingWorkflowPackage());
    const report = await openImportReport(user);
    await within(report).findByRole("region", { name: "本地依赖" });
    const record = state.workflows.workflows.find(
      (item) => item.workflow.id === "wf-local",
    )!;
    /** Reads the Skill references a stored snapshot carries. */
    const references = (snapshot: { graph: string }) =>
      JSON.parse(snapshot.graph).nodes[0].data.agentConfig.skills.map(
        (binding: { skillId: string }) => binding.skillId,
      );
    return { user, client, state, report, record, references };
  }

  it("writes the preselected plugin Skill to the draft and a new version", async () => {
    const { user, report, record, references } = await openReport();
    expect(
      within(report).getByRole("combobox", {
        name: /本地没有 Skill「review」/,
      }),
    ).toHaveValue(pluginReview.id);
    expect(references(record.draft)).toEqual(["local:review"]);

    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );

    expect(await within(report).findByText(/已替换，并发布版本/)).toBeVisible();
    expect(references(record.draft)).toEqual([pluginReview.id]);
    expect(record.published.map(references)).toEqual(
      expect.arrayContaining([["local:review"], [pluginReview.id]]),
    );
    expect(record.published).toHaveLength(2);
    await waitFor(() =>
      expect(within(report).queryByRole("combobox")).toBeNull(),
    );
  });

  it("replaces a retired local UUID with a same-named plugin Skill and publishes", async () => {
    const { user, report, record, references } = await openReport(
      (state) => {
        const record = state.workflows.workflows.find(
          (item) => item.workflow.id === "wf-local",
        )!;
        const graph = agentGraph({ skills: ["old-local-uuid"] });
        record.draft.graph = graph;
        record.published[0] = { ...record.published[0]!, graph };
      },
      (handlers) => {
        handlers.listSkills = async () => ({
          skills: [pluginReview],
          storageRootReachable: true,
          retiredSkillIds: ["old-local-uuid"],
          localSkillNamesForExport: { "old-local-uuid": "review" },
        });
      },
    );
    expect(
      within(report).getByRole("combobox", {
        name: /本地没有 Skill「review」/,
      }),
    ).toHaveValue(pluginReview.id);

    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );

    expect(await within(report).findByText(/已替换，并发布版本/)).toBeVisible();
    expect(references(record.draft)).toEqual([pluginReview.id]);
    expect(record.published).toHaveLength(2);
    expect(references(record.published[1]!)).toEqual([pluginReview.id]);
  });

  it("still offers the replacement beside a disabled binding that names no Skill", async () => {
    const { user, report, record } = await openReport((state) => {
      const { draft, published } = state.workflows.workflows.find(
        (item) => item.workflow.id === "wf-local",
      )!;
      for (const snapshot of [draft, published[0]!]) {
        const graph = JSON.parse(snapshot.graph);
        graph.nodes[0].data.agentConfig.skills.unshift({ enabled: false });
        snapshot.graph = JSON.stringify(graph);
      }
    });
    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );
    expect(await within(report).findByText(/已替换，并发布版本/)).toBeVisible();
    expect(
      JSON.parse(record.draft.graph).nodes[0].data.agentConfig.skills,
    ).toEqual([
      { enabled: false },
      { skillId: pluginReview.id, enabled: true },
    ]);
  });

  it("leaves the graph to the backend, which rewrites and publishes it in one call", async () => {
    const { user, client, report } = await openReport();
    const updateDraft = vi.spyOn(client.workflow, "updateDraft");
    const publish = vi.spyOn(client.workflow, "publish");
    const rewrite = vi.spyOn(client.workflow, "rewriteSkillReferences");
    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );
    expect(await within(report).findByText(/已替换，并发布版本/)).toBeVisible();
    // The frontend would round numbers beyond 2^53 if it wrote the graph itself.
    expect(updateDraft).not.toHaveBeenCalled();
    expect(publish).not.toHaveBeenCalled();
    expect(rewrite).toHaveBeenCalledWith({
      workflowId: "wf-local",
      expectedPublishedSnapshotId: "wf-local-v1",
      replacements: [
        { oldReference: "local:review", newReference: pluginReview.id },
      ],
      validation: "new_references_only",
    });
  });

  it("asks for a choice between several plugins and publishes nothing before it", async () => {
    const other: Skill = {
      ...pluginReview,
      id: "plugin:official/other:review",
      namespace: "official/other",
      source: {
        kind: "plugin",
        pluginId: "official/other",
        origin: { kind: "official" },
      },
    };
    const { user, report, record, references } = await openReport((state) => {
      state.skills.skills = [pluginReview, other];
    });
    const choice = within(report).getByRole("combobox");
    expect(choice).toHaveValue("");
    expect(
      within(report).queryByRole("button", { name: "替换并发布新版本" }),
    ).toBeNull();

    await user.selectOptions(choice, other.id);
    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );
    expect(await within(report).findByText(/已替换，并发布版本/)).toBeVisible();
    expect(references(record.draft)).toEqual([other.id]);
  });

  it("leaves unpublished edits alone and points to the editor", async () => {
    const { user, report, record } = await openReport((state) => {
      const record = state.workflows.workflows.find(
        (item) => item.workflow.id === "wf-local",
      )!;
      const edited = JSON.parse(record.draft.graph);
      edited.nodes[0].data.title = "未完成的改动";
      record.draft.graph = JSON.stringify(edited);
    });
    const before = record.draft.graph;
    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );
    expect(await within(report).findByRole("alert")).toHaveTextContent(
      "有未发布的改动，没有自动替换",
    );
    expect(record.draft.graph).toBe(before);
    expect(record.published).toHaveLength(1);
    expect(
      within(report).getByRole("button", { name: "去编辑器处理" }),
    ).toBeVisible();
  });

  it("writes nothing when the plugin Skill disappeared before confirming", async () => {
    const { user, state, report, record } = await openReport();
    const before = record.draft.graph;
    state.skills.skills = [];
    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );
    expect(await within(report).findByRole("alert")).toHaveTextContent(
      "可用的 Skill 已经变化",
    );
    expect(record.draft.graph).toBe(before);
    expect(record.published).toHaveLength(1);
    // With no candidate left, the way out is importing the local Skill.
    expect(
      await within(report).findByRole("button", { name: "去导入 Skill" }),
    ).toBeVisible();
  });

  it("replaces and publishes when only the canvas moved since the last version", async () => {
    const { user, report, record, references } = await openReport((state) => {
      const record = state.workflows.workflows.find(
        (item) => item.workflow.id === "wf-local",
      )!;
      const moved = JSON.parse(record.draft.graph);
      moved.viewport = { x: 240, y: -80, zoom: 1.5 };
      record.draft.graph = JSON.stringify(moved);
    });
    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );
    expect(await within(report).findByText(/已替换，并发布版本/)).toBeVisible();
    expect(references(record.draft)).toEqual([pluginReview.id]);
    expect(record.published).toHaveLength(2);
    expect(references(record.published[1]!)).toEqual([pluginReview.id]);
    // The moved canvas is what both the draft and the new version keep.
    for (const snapshot of [record.draft, record.published[1]!]) {
      expect(JSON.parse(snapshot.graph).viewport).toEqual({
        x: 240,
        y: -80,
        zoom: 1.5,
      });
    }
  });

  it("replaces and publishes when the draft only orders its fields differently", async () => {
    const { user, report, record } = await openReport((state) => {
      const record = state.workflows.workflows.find(
        (item) => item.workflow.id === "wf-local",
      )!;
      const { edges, ...rest } = JSON.parse(record.draft.graph);
      record.draft.graph = JSON.stringify({ edges, ...rest });
    });
    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );
    expect(await within(report).findByText(/已替换，并发布版本/)).toBeVisible();
    expect(record.published).toHaveLength(2);
  });

  it("publishes the chosen Skill while another local Skill stays missing", async () => {
    const { user, report, record } = await openReport((state) => {
      const record = state.workflows.workflows.find(
        (item) => item.workflow.id === "wf-local",
      )!;
      const graph = agentGraph({ skills: ["local:review", "local:lint"] });
      record.draft.graph = graph;
      record.published[0] = { ...record.published[0]!, graph };
    });
    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );
    expect(await within(report).findByText(/已替换，并发布版本/)).toBeVisible();
    const bindings = (snapshot: { graph: string }) =>
      JSON.parse(snapshot.graph).nodes[0].data.agentConfig.skills.map(
        (binding: { skillId: string }) => binding.skillId,
      );
    expect(bindings(record.published[1]!)).toEqual([
      pluginReview.id,
      "local:lint",
    ]);
  });

  it("writes nothing and says why when the backend refuses the new version", async () => {
    const { user, client, report, record } = await openReport();
    const before = record.draft.graph;
    vi.spyOn(client.workflow, "rewriteSkillReferences").mockResolvedValue({
      status: "preflight_failed",
      snapshot: null,
      errorCode: "workflow_run_graph_parse",
      errorMessage: "node agent has no prompt",
    });
    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );
    expect(await within(report).findByRole("alert")).toHaveTextContent(
      "替换失败：node agent has no prompt",
    );
    expect(record.draft.graph).toBe(before);
    expect(record.published).toHaveLength(1);
  });

  it("keeps the draft unloaded in the editor exactly while it is rewritten", async () => {
    const { user, client, report, record } = await openReport();
    const saveDraft = vi.fn(async () => true);
    const unexpected = () => {
      throw new Error("Unexpected editor operation");
    };
    act(() =>
      useWorkflowEditorStore.getState().registerActions({
        select: unexpected,
        create: unexpected,
        copy: unexpected,
        rename: unexpected,
        delete: unexpected,
        openImport: unexpected,
        exportFile: unexpected,
        saveDraft,
        leave: unexpected,
      }),
    );
    const rewrite = client.workflow.rewriteSkillReferences;
    let rewritingDuringWrite: string[] = [];
    vi.spyOn(client.workflow, "rewriteSkillReferences").mockImplementation(
      (input) => {
        rewritingDuringWrite = [
          ...useWorkflowEditorStore.getState().rewritingWorkflowIds,
        ];
        return rewrite(input);
      },
    );
    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );
    expect(await within(report).findByText(/已替换，并发布版本/)).toBeVisible();
    expect(saveDraft).toHaveBeenCalledWith("wf-local");
    expect(rewritingDuringWrite).toEqual(["wf-local"]);
    expect(useWorkflowEditorStore.getState().rewritingWorkflowIds.size).toBe(0);
    expect(record.published).toHaveLength(2);
    act(() => useWorkflowEditorStore.getState().registerActions(null));
  });

  it("writes nothing when the open editor cannot save its edits", async () => {
    const { user, report, record } = await openReport();
    const unexpected = () => {
      throw new Error("Unexpected editor operation");
    };
    act(() =>
      useWorkflowEditorStore.getState().registerActions({
        select: unexpected,
        create: unexpected,
        copy: unexpected,
        rename: unexpected,
        delete: unexpected,
        openImport: unexpected,
        exportFile: unexpected,
        saveDraft: async () => false,
        leave: unexpected,
      }),
    );
    const before = record.draft.graph;
    await user.click(
      within(report).getByRole("button", { name: "替换并发布新版本" }),
    );
    expect(await within(report).findByRole("alert")).toBeVisible();
    expect(record.draft.graph).toBe(before);
    expect(record.published).toHaveLength(1);
    act(() => useWorkflowEditorStore.getState().registerActions(null));
  });

  it("reminds that the local Skill differs from the one the package was made with", async () => {
    const { report } = await openReport((state) => {
      state.skills.skills = [
        {
          id: "local-review",
          namespace: "local",
          name: "review",
          description: "",
          source: { kind: "local" },
          availability: "available",
        },
      ];
      state.skills.localDigests = { review: `sha256:${"b".repeat(64)}` };
      const record = state.workflows.workflows.find(
        (item) => item.workflow.id === "wf-local",
      )!;
      record.draft.graph = JSON.stringify({
        ...JSON.parse(record.draft.graph),
        skillDigests: { "local:review": `sha256:${"a".repeat(64)}` },
      });
    });
    expect(
      await within(report).findByText(/本地的内容和作者的不同/),
    ).toBeVisible();
    expect(within(report).queryByText(/项启用依赖尚未就绪/)).toBeNull();
  });
});

it.each(["pack_uninstall_plan_changed", "plugin_operation_busy"] as const)(
  "handles %s without losing the user's confirmation dialog",
  async (code) => {
    const user = userEvent.setup();
    const { state, handlers, client } = clientWithPack();
    seedInstalledPack(state, [
      {
        memberId: CORE_MEMBER_ID,
        versionAtInstall: "1.0.0",
        ownership: "managed_by_pack",
        state: { state: "expected_and_present" },
      },
      {
        memberId: LINT_MEMBER_ID,
        versionAtInstall: "1.0.0",
        ownership: "managed_by_pack",
        state: { state: "expected_and_present" },
      },
    ]);
    const readPlan = vi.spyOn(handlers, "packUninstallPlan");
    const uninstall = vi
      .spyOn(handlers, "uninstallPack")
      .mockImplementationOnce(async () => {
        if (code === "pack_uninstall_plan_changed") {
          seedInstalledPack(state, state.packInstallations[0].members.slice(1));
        }
        throw new RemoteContractError(
          { code, params: {}, requestId: "plan-change" },
          null,
        );
      });
    renderSettings(client);
    await user.click(
      await screen.findByRole("button", { name: /卸载集合包|Uninstall pack/ }),
    );
    const dialog = await screen.findByRole("alertdialog");
    const confirm = within(dialog).getByRole("button", {
      name: /确认卸载|^Uninstall$/,
    });
    await waitFor(() => expect(confirm).toBeEnabled());
    const readsBefore = readPlan.mock.calls.length;
    await user.click(confirm);
    await waitFor(() => expect(uninstall).toHaveBeenCalledOnce());
    await waitFor(() => expect(confirm).toBeEnabled());
    if (code === "pack_uninstall_plan_changed") {
      expect(readPlan.mock.calls.length).toBeGreaterThan(readsBefore);
      expect(
        within(dialog).queryByText(/ora-space.python-core/),
      ).not.toBeInTheDocument();
    } else {
      expect(readPlan.mock.calls).toHaveLength(readsBefore);
      expect(
        within(dialog).getByText(/ora-space.python-core/),
      ).toBeInTheDocument();
    }
    await user.click(confirm);
    await waitFor(() => expect(state.packInstallations).toHaveLength(0));
  },
);
function clientWithExpandableMarketplace() {
  const { client, state } = clientWithWeather();
  const base = state.availablePlugins[0]!;
  for (let i = 1; i <= 6; i++)
    state.availablePlugins.push({
      ...base,
      id: "official/item" + i,
      name: "item" + i,
      title: "Item " + i,
      kind: i === 6 ? "skill" : "agent",
    });
  return { client, state };
}

it("ignores held Enter after marketplace expansion until a fresh press", async () => {
  const user = userEvent.setup();
  const { client, state } = clientWithExpandableMarketplace();
  state.pluginReadmes.set("official/item4", "Fourth item details");
  renderSettings(client);
  const expand = await screen.findByRole("button", {
    name: /^(展开全部|Show all)$/,
  });
  expand.focus();
  await user.keyboard("{Enter>}");
  const card = screen.getByRole("button", { name: /Item 4/ });
  expect(card).toHaveFocus();
  fireEvent.keyDown(card, { key: "Enter", code: "Enter", repeat: true });
  expect(card).toHaveFocus();
  await user.keyboard("{/Enter}{Enter}");
  expect(await screen.findByText("Fourth item details")).toBeVisible();
});

it("keeps the marketplace group and preview folded during repeated Enter keydowns", async () => {
  const user = userEvent.setup();
  const { client } = clientWithExpandableMarketplace();
  renderSettings(client);
  const group = await screen.findByRole("button", { name: "Agent" });
  const footer = screen.getByRole("button", { name: /^(展开全部|Show all)$/ });
  await user.click(footer);
  expect(footer).toHaveAttribute("aria-expanded", "true");
  for (const button of [footer, group]) {
    button.focus();
    await user.keyboard("{Enter>}");
    expect(button).toHaveAttribute("aria-expanded", "false");
    // A cancelled keydown suppresses the browser's repeated native click.
    expect(
      fireEvent.keyDown(button, { key: "Enter", code: "Enter", repeat: true }),
    ).toBe(false);
    expect(button).toHaveFocus();
    await user.keyboard("{/Enter}{Enter}");
    expect(button).toHaveAttribute("aria-expanded", "true");
  }
});

it("keeps the footer in view only when collapsing by keyboard", async () => {
  const user = userEvent.setup();
  const { client } = clientWithExpandableMarketplace();
  renderSettings(client);
  const footer = await screen.findByRole("button", {
    name: /^(展开全部|Show all)$/,
  });
  const revealFooter = vi.fn();
  footer.scrollIntoView = revealFooter;
  await user.click(footer);
  await user.keyboard("{Enter}");
  expect(revealFooter).toHaveBeenCalledWith({ block: "nearest" });
  await user.click(footer);
  await user.click(footer);
  expect(footer).toHaveAttribute("aria-expanded", "false");
  expect(revealFooter).toHaveBeenCalledTimes(1);
});

it("browses marketplace groups independently and reveals hidden matches", async () => {
  const user = userEvent.setup();
  const { client } = clientWithExpandableMarketplace();
  renderSettings(client);
  const group = await screen.findByRole("button", { name: "Agent" });
  expect(screen.queryByText("Item 5")).toBeNull();
  screen.getByRole("button", { name: /^(展开全部|Show all)$/ }).focus();
  await user.keyboard(" ");
  expect(screen.getByRole("button", { name: /Item 4/ })).toHaveFocus();
  expect(screen.getByText("Item 5")).toBeVisible();
  await user.click(group);
  expect(screen.queryByText("Item 5")).toBeNull();
  expect(screen.getByText("Item 6")).toBeVisible();
  await user.type(screen.getByRole("textbox"), "item5");
  expect(screen.getByText("Item 5")).toBeVisible();
  await user.clear(screen.getByRole("textbox"));
  const restored = screen.getByRole("button", { name: "Agent" });
  expect(restored).toHaveAttribute("aria-expanded", "false");
  await user.click(restored);
  expect(screen.getByText("Item 5")).toBeVisible();
  await user.click(
    screen.getByRole("button", { name: /收起列表|Collapse list/ }),
  );
  expect(screen.queryByText("Item 5")).toBeNull();
  await user.click(
    screen.getByRole("button", { name: /^(展开全部|Show all)$/ }),
  );
  expect(screen.getByText("Item 5")).toBeVisible();
});
it("tabs into the fifth installed pack after keyboard expansion", async () => {
  const user = userEvent.setup();
  const { client, state } = clientWithPack();
  state.packInstallations = Array.from({ length: 5 }, (_, i) => ({
    packId: "official/pack-" + i,
    sourceUrl: "https://github.com/ora-space/marketplace",
    members: [],
  }));
  renderSettings(client);
  const expand = await screen.findByRole("button", {
    name: /^(展开全部|Show all)$/,
  });
  expand.focus();
  await user.keyboard("{Enter}");
  expect(document.activeElement).toHaveTextContent("pack-4");
  await user.tab();
  expect(
    screen.getAllByRole("button", { name: /卸载集合包|Uninstall pack/ })[4],
  ).toHaveFocus();
});
it("folds large healthy packs and expands the member list on demand", async () => {
  const { client, state } = clientWithPack();
  const members = Array.from({ length: 8 }, (_, i) => ({
    memberId: "official/member" + i,
    versionAtInstall: "1.0.0",
    ownership: "managed_by_pack" as const,
    state: { state: "expected_and_present" as const },
  }));
  seedInstalledPack(state, members);
  renderSettings(client);
  const summary = await screen.findByText(/8 个成员|8 members/);
  const list = summary.closest("details");
  expect(list).not.toBeNull();
  expect(list).not.toHaveAttribute("open");
  await userEvent.setup().click(summary);
  expect(list).toHaveAttribute("open");
});
it("searches installed plugins beyond the visible rows", async () => {
  const user = userEvent.setup();
  const { client, state } = clientWithWeather();
  state.installedPlugins = Array.from({ length: 38 }, (_, i) => ({
    ...weatherInstalled(),
    id: "official/weather" + i,
    name: "weather" + i,
    displayName: "Weather " + i,
  }));
  renderSettings(client);
  await openManagePlugins(user);
  await screen.findByText("Weather 0");
  expect(screen.queryByText("Weather 37")).toBeNull();
  await user.keyboard("{Control>}f{/Control}");
  expect(screen.getByRole("textbox")).toHaveFocus();
  expect(screen.queryByText("Weather 6")).toBeNull();
  const toggle = screen.getByRole("button", {
    name: /^(展开全部|Show all)$/,
  });
  toggle.focus();
  await user.keyboard("{Enter}");
  expect(screen.getByText("Weather 6")).toBeVisible();
  await user.tab();
  expect(screen.getByRole("button", { name: /Weather 6/ })).toHaveFocus();
  expect(toggle).toHaveAccessibleName(/^(收起列表|Collapse list)$/);
  await user.click(toggle);
  expect(screen.queryByText("Weather 6")).toBeNull();
  await user.type(screen.getByRole("textbox"), "weather37");
  expect(await screen.findByText("Weather 37")).toBeVisible();
  expect(screen.queryByRole("combobox")).toBeNull();
});
it("delivers install failures even when the category is collapsed", async () => {
  const user = userEvent.setup();
  const { client, handlers } = clientWithWeather();
  let fail!: (e: Error) => void;
  const install = vi.spyOn(handlers, "installPlugin").mockImplementation(
    () =>
      new Promise<never>((_, reject) => {
        fail = reject;
      }),
  );
  const toastError = vi
    .spyOn(toast, "error")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);
  await user.click(
    await screen.findByRole("button", { name: /^(安装|Install)$/ }),
  );
  await waitFor(() => expect(install).toHaveBeenCalled());
  await user.click(screen.getByRole("button", { name: "Agent" }));
  expect(screen.queryByText("Weather")).toBeNull();
  await act(async () => {
    fail(new Error("install failed"));
  });
  await waitFor(() => expect(toastError).toHaveBeenCalledTimes(1));
});
it("keeps the workflow report when searching during an install", async () => {
  const user = userEvent.setup();
  const { client, state, handlers } = clientWithWorkflowPackage();
  state.installedPlugins = [];
  state.availablePlugins = [workflowListing()];
  state.installedWorkflows = [
    {
      state: "imported",
      pluginId: WORKFLOW_PLUGIN_ID,
      sourceFile: "assets/workflows/1.0.0.json",
      workflowId: "workflow-1",
      name: "导入流程",
      version: "1.0.0",
    },
  ];
  const original = handlers.installPlugin!;
  let resume!: () => void;
  const gate = new Promise<void>((resolve) => {
    resume = resolve;
  });
  const install = vi
    .spyOn(handlers, "installPlugin")
    .mockImplementation(async (req, options) => {
      await gate;
      return original(req, options);
    });
  renderSettings(client);
  await user.click(
    await screen.findByRole("button", { name: /^(安装|Install)$/ }),
  );
  await waitFor(() => expect(install).toHaveBeenCalled());
  await user.type(screen.getByRole("textbox"), "notfound");
  expect(screen.queryByRole("button", { name: /^(安装|Install)$/ })).toBeNull();
  await act(async () => resume());
  expect(
    await screen.findByText(/工作流导入结果|Workflow import result/),
  ).toBeVisible();
});
it("filters a category directly and searches across categories with the keyboard", async () => {
  const user = userEvent.setup();
  const { state, client } = clientWithWeather();
  const base = state.availablePlugins[0]!;
  state.availablePlugins.push(
    { ...base, kind: "mcp", id: "official/maps", name: "maps", title: "Maps" },
    {
      ...base,
      kind: "skill",
      id: "official/review",
      name: "review",
      title: "Review",
    },
  );
  renderSettings(client);
  const filter = await screen.findByRole("button", {
    name: /只看 Skill|Show only Skill/,
  });
  await user.click(filter);
  await openManagePlugins(user);
  await user.click(screen.getByRole("tab", { name: /插件市场|Marketplace/ }));
  expect(screen.queryByText("Maps")).toBeNull();
  expect(screen.getByText("Review")).toBeVisible();
  await user.keyboard("{Control>}f{/Control}");
  expect(screen.getByRole("textbox")).toHaveFocus();
  await user.keyboard("maps");
  expect(screen.getByText("Maps")).toBeVisible();
  expect(screen.queryByText("Review")).toBeNull();
  await user.keyboard("{Escape}");
  expect(screen.queryByText("Maps")).toBeNull();
  expect(
    screen.getByRole("button", { name: /只看 Skill|Show only Skill/ }),
  ).toHaveAttribute("aria-pressed", "true");
  expect(screen.getByText("Review")).toBeVisible();
  expect(screen.getByRole("textbox")).toHaveValue("");
});
it("reports initialization failure after the installed row is filtered out", async () => {
  const user = userEvent.setup();
  const { client, handlers } = clientWithInstalledHook();
  let fail!: (e: Error) => void;
  const init = vi.spyOn(handlers, "initializeHook").mockImplementation(
    () =>
      new Promise<never>((_, reject) => {
        fail = reject;
      }),
  );
  const toastError = vi
    .spyOn(toast, "error")
    .mockClear()
    .mockImplementation(() => "toast");
  renderSettings(client);
  await openManagePlugins(user);
  await user.click(
    await screen.findByRole("button", { name: /初始化|Initialize/ }),
  );
  await waitFor(() => expect(init).toHaveBeenCalled());
  await user.type(screen.getByRole("textbox"), "notfound");
  expect(
    screen.queryByRole("button", { name: /初始化|Initialize/ }),
  ).toBeNull();
  await act(async () => fail(new Error("initialization failed")));
  await waitFor(() =>
    expect(toastError).toHaveBeenCalledWith(
      expect.stringMatching(/初始化失败|Initialization failed/),
      expect.anything(),
    ),
  );
});

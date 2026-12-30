import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type {
  ContractsClient,
  InstalledPlugin,
  McpHealthEntry,
  Session,
  SessionMcpSelection,
} from "@ora/contracts";
import { createChatStore } from "@ora/chat";
import { toast } from "@ora/ui";
import { describe, expect, it, vi } from "vitest";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import {
  createPluginMemory,
  pluginHandlers,
  seedMcpHealth,
} from "../../test/memory/plugins";
import { PlatformProvider } from "../../platform";
import { createStubPlatform } from "../../test/stub-platform";
import "../../i18n/i18n-instance";
import { mcpHealthKeys } from "../../state/data/mcp-health";
import { useMcpHealth } from "../../state/hooks/use-mcp-health";
import { useUiStore } from "../../state/stores/ui-store";
import { SessionMcpHealthBanner } from "./session-mcp-health-banner";
import { Composer } from "./composer";

/** The workspace directory this fixture's platform reports for every workspace. */
const WORKSPACE_CWD = "/ws/project";

/** Builds one installed MCP package whose configuration is complete. */
function mcpPlugin(id: string, displayName: string): InstalledPlugin {
  const name = id.split("/")[1] ?? id;
  return {
    id,
    namespace: "official",
    name,
    displayName,
    version: "1.0.0",
    description: `${name} MCP server`,
    homepage: null,
    license: null,
    origin: { kind: "official" },
    logo: null,
    installationValidity: { validity: "valid" },
    configuration: { state: "available", completeness: "complete" },
    runtime: "stopped",
    kind: "mcp",
  };
}

/** Builds one Host health entry for the Session view. */
function entry(
  pluginId: string,
  status: McpHealthEntry["status"],
): McpHealthEntry {
  return {
    identity: {
      pluginId,
      packageVersion: "1.0.0",
      configurationRevision: 1,
      transport: "stdio",
      cwd: WORKSPACE_CWD,
    },
    status,
  };
}

/** Builds one persisted session with the requested MCP authorization. */
function session(mcpSelection: SessionMcpSelection): Session {
  return {
    id: "session-1",
    workspaceId: "workspace-1",
    title: "Review",
    agentRef: "official/opencode",
    status: "running",
    historyState: { type: "writable" },
    mcpSelection,
  };
}

/**
 * Marks the point at which the health query answered, so "no banner" is only asserted once the
 * data the banner reads has actually arrived.
 */
function HealthSettled() {
  const health = useMcpHealth(WORKSPACE_CWD);
  if (!health.isSuccess) return null;
  return <span data-testid="mcp-health-settled" />;
}

/** Renders the banner over a mock backend seeded with the given packages and health entries. */
function renderBanner(options: {
  plugins?: InstalledPlugin[];
  entries?: McpHealthEntry[];
  bound: Session;
  cardEntries?: McpHealthEntry[];
}) {
  const state = createPluginMemory();
  state.installedPlugins = options.plugins ?? [];
  seedMcpHealth(state, WORKSPACE_CWD, options.entries ?? []);
  const backendHandlers = pluginHandlers(state);
  const listHealth = vi.spyOn(backendHandlers, "listMcpHealth");
  const probe = vi.spyOn(backendHandlers, "probeMcpHealth");
  const client: ContractsClient = createTestClient(backendHandlers);
  const stub = createStubPlatform();
  const platform = {
    ...stub,
    locationActions: {
      ...stub.locationActions,
      resolveWorkspaceCwd: async () => WORKSPACE_CWD,
    },
  };
  const queries = createTestQueryClient();
  if (options.cardEntries)
    queries.setQueryData(mcpHealthKeys.view(null), options.cardEntries);
  const Wrapper = createHookWrapper(
    client,
    queries,
    createChatStore(client.session),
  );
  const view = (bound: Session) => (
    <Wrapper>
      <PlatformProvider adapter={platform}>
        <SessionMcpHealthBanner session={bound} />
        <HealthSettled />
      </PlatformProvider>
    </Wrapper>
  );
  const { rerender } = render(view(options.bound));
  return {
    listHealth,
    probe,
    state,
    refresh: () =>
      queries.refetchQueries({ queryKey: mcpHealthKeys.view(WORKSPACE_CWD) }),
    update(entries: McpHealthEntry[], bound = options.bound) {
      act(() => {
        queries.setQueryData(mcpHealthKeys.view(WORKSPACE_CWD), entries);
        rerender(view(bound));
      });
    },
  };
}

/** Lets the test settle concurrent Host requests in a specific order. */
function pendingProbe() {
  let resolve!: (result: { entry: McpHealthEntry }) => void;
  let reject!: (cause: Error) => void;
  const promise = new Promise<{ entry: McpHealthEntry }>((accept, fail) => {
    resolve = accept;
    reject = fail;
  });
  return { promise, resolve, reject };
}

describe("SessionMcpHealthBanner", () => {
  const unhealthy = entry("official/unreachable", {
    status: "unhealthy",
    error_code: "mcp_http_unauthorized",
  });

  it("never shows cached card failures while resolving the workspace", async () => {
    renderBanner({
      bound: session({ mode: "automatic" }),
      cardEntries: [unhealthy],
    });
    expect(screen.queryByRole("status")).toBeNull();
    await screen.findByTestId("mcp-health-settled");
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("does not overwrite a new configuration when an older probe finishes", async () => {
    const user = userEvent.setup();
    const { probe, listHealth, update } = renderBanner({
      bound: session({ mode: "automatic" }),
      entries: [unhealthy],
    });
    const result = pendingProbe();
    probe.mockImplementationOnce(() => result.promise);
    await user.click(
      await screen.findByRole("button", { name: /重新检测|Recheck/ }),
    );
    const revised = entry("official/unreachable", {
      status: "unhealthy",
      error_code: "mcp_probe_timeout",
    });
    revised.identity.configurationRevision++;
    update([revised]);
    expect(screen.getByRole("status")).toHaveTextContent("mcp_probe_timeout");
    // A replacement must be actionable before the previous request returns.
    expect(
      screen.getByRole("button", { name: /重新检测|Recheck/ }),
    ).toBeEnabled();
    // A failed refresh must not mask a stale write to the cached list.
    listHealth.mockRejectedValueOnce(new Error("refresh failed"));
    await act(async () =>
      result.resolve({
        entry: entry("official/unreachable", { status: "healthy" }),
      }),
    );
    await waitFor(() =>
      expect(screen.queryByTestId("mcp-health-settled")).toBeNull(),
    );
    expect(screen.getByRole("status")).toHaveTextContent("mcp_probe_timeout");
    expect(
      screen.getByRole("button", { name: /重新检测|Recheck/ }),
    ).toBeEnabled();
  });

  it("rechecks only the requested server with the Session cwd and clears recovered rows", async () => {
    const user = userEvent.setup();
    const timeout = entry("official/slow", {
      status: "unhealthy",
      error_code: "mcp_probe_timeout",
    });
    const { probe, state } = renderBanner({
      bound: session({ mode: "automatic" }),
      entries: [timeout, unhealthy],
    });
    const slow = await screen.findByRole("button", {
      name: /重新检测 official\/slow|Recheck official\/slow/,
    });
    expect(probe).not.toHaveBeenCalled();
    state.probeMcpHealthResult = entry("official/slow", { status: "healthy" });
    await user.click(slow);
    await waitFor(() => expect(slow).not.toBeInTheDocument());
    expect(probe).toHaveBeenCalledTimes(1);
    expect(probe.mock.calls[0]?.[0]).toEqual({
      pluginId: "official/slow",
      cwd: WORKSPACE_CWD,
    });
    expect(screen.getByRole("status")).toHaveTextContent(
      "official/unreachable",
    );
    expect(screen.getByRole("status")).not.toHaveTextContent("official/slow");
    state.probeMcpHealthResult = entry("official/unreachable", {
      status: "healthy",
    });
    await user.click(screen.getByRole("button", { name: /重新检测|Recheck/ }));
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
  });

  it("keeps a concurrent check mounted through a Host refresh and retryable on error", async () => {
    const user = userEvent.setup();
    const other = entry("official/other", unhealthy.status);
    const { probe, state, listHealth } = renderBanner({
      bound: session({ mode: "automatic" }),
      entries: [unhealthy, other],
    });
    const first = pendingProbe();
    const second = pendingProbe();
    probe
      .mockImplementationOnce(() => first.promise)
      .mockImplementationOnce(() => second.promise);
    const a = await screen.findByRole("button", {
      name: /official\/unreachable/,
    });
    const b = screen.getByRole("button", { name: /official\/other/ });
    await user.click(a);
    await user.click(b);
    await waitFor(() => expect(b).toBeDisabled());
    seedMcpHealth(state, WORKSPACE_CWD, [
      unhealthy,
      entry("official/other", { status: "unknown", reason: "not_probed" }),
    ]);
    const before = listHealth.mock.calls.length;
    await act(async () => first.resolve({ entry: unhealthy }));
    await waitFor(() =>
      expect(listHealth.mock.calls.length).toBeGreaterThan(before),
    );
    await waitFor(() => expect(a).toBeEnabled());
    expect(b).toBeInTheDocument();
    expect(b).toHaveAttribute("aria-busy", "true");
    const showError = vi.spyOn(toast, "error").mockReturnValue("test");
    try {
      await act(async () => second.reject(new Error("request failed")));
      await waitFor(() => expect(showError).toHaveBeenCalledOnce());
      await waitFor(() => expect(b).toBeEnabled());
      expect(b).toHaveAttribute("aria-busy", "false");
      state.probeMcpHealthResult = entry("official/other", {
        status: "healthy",
      });
      await user.click(b);
      await waitFor(() => expect(b).not.toBeInTheDocument());
      expect(a).toBeEnabled();
    } finally {
      showError.mockRestore();
    }
  });

  it("forgets only recovered dismissals, and resets dismissal when failures grow", async () => {
    const user = userEvent.setup();
    const other = entry("official/other", unhealthy.status);
    const { update } = renderBanner({
      bound: session({ mode: "automatic" }),
      entries: [unhealthy, other],
    });
    const dismiss = async () =>
      user.click(
        await screen.findByRole("button", {
          name: /关闭 MCP 提示|Dismiss MCP warning/,
        }),
      );
    await dismiss();
    update([unhealthy, entry("official/other", { status: "healthy" })]);
    expect(screen.queryByRole("status")).toBeNull();
    update([unhealthy, other]);
    expect(screen.getByRole("status")).toHaveTextContent("official/other");
    update([unhealthy]);
    await dismiss();
    update([unhealthy, other]);
    expect(screen.getByRole("status")).toHaveTextContent("official/other");
    update([unhealthy]);
    expect(screen.getByRole("status")).toHaveTextContent(
      "official/unreachable",
    );
  });

  it("never carries a failure into an unprobed replacement or past removal", async () => {
    const { update } = renderBanner({
      bound: session({ mode: "automatic" }),
      entries: [unhealthy],
    });
    await screen.findByRole("status");
    const pending = entry("official/unreachable", {
      status: "unknown",
      reason: "not_probed",
    });
    update([pending]);
    expect(screen.getByRole("status")).toHaveTextContent(
      "mcp_http_unauthorized",
    );
    update([
      {
        ...pending,
        identity: { ...pending.identity, packageVersion: "2.0.0" },
      },
    ]);
    expect(screen.queryByRole("status")).toBeNull();
    update([unhealthy]);
    expect(screen.getByRole("status")).toBeVisible();
    update([]);
    update([pending]);
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("keeps a pending check busy when a new failure reopens the dismissed banner", async () => {
    const user = userEvent.setup();
    const { probe, state, update } = renderBanner({
      bound: session({ mode: "automatic" }),
      entries: [unhealthy],
    });
    const pending = pendingProbe();
    probe.mockImplementationOnce(() => pending.promise);
    await user.click(
      await screen.findByRole("button", { name: /official\/unreachable/ }),
    );
    await user.click(
      screen.getByRole("button", { name: /关闭 MCP 提示|Dismiss MCP warning/ }),
    );
    expect(screen.queryByRole("status")).toBeNull();
    expect(
      screen.queryByRole("button", { name: /official\/unreachable/ }),
    ).toBeNull();

    const other = entry("official/other", unhealthy.status);
    update([
      entry("official/unreachable", {
        status: "unknown",
        reason: "not_probed",
      }),
      other,
    ]);
    const busy = screen.getByRole("button", { name: /official\/unreachable/ });
    expect(busy).toBeDisabled();
    expect(busy).toHaveAttribute("aria-busy", "true");
    expect(busy).toHaveAccessibleName(
      /正在检测 official\/unreachable|Checking official\/unreachable/,
    );
    expect(
      screen.getByRole("button", { name: /official\/other/ }),
    ).toBeEnabled();
    await user.click(busy);
    expect(probe).toHaveBeenCalledTimes(1);

    seedMcpHealth(state, WORKSPACE_CWD, [unhealthy, other]);
    await act(async () => pending.resolve({ entry: unhealthy }));
    const retry = await screen.findByRole("button", {
      name: /重新检测 official\/unreachable|Recheck official\/unreachable/,
    });
    expect(retry).toBeEnabled();
    expect(retry).toHaveAttribute("aria-busy", "false");
  });

  it("allows dismissal during a pending check without repeating the same warning", async () => {
    const user = userEvent.setup();
    const { probe, listHealth, update } = renderBanner({
      bound: session({ mode: "automatic" }),
      entries: [unhealthy],
    });
    const pending = pendingProbe();
    probe.mockImplementationOnce(() => pending.promise);
    const recheck = await screen.findByRole("button", {
      name: /重新检测|Recheck/,
    });
    await user.click(recheck);
    await waitFor(() => expect(recheck).toBeDisabled());
    update([unhealthy, entry("official/other", unhealthy.status)]);
    expect(
      screen.getByRole("button", {
        name: /重新检测 official\/other|Recheck official\/other/,
      }),
    ).toBeEnabled();
    update([unhealthy]);
    expect(recheck).toBeDisabled();
    await user.click(recheck);
    expect(probe).toHaveBeenCalledTimes(1);
    await user.click(
      screen.getByRole("button", { name: /关闭 MCP 提示|Dismiss MCP warning/ }),
    );
    expect(screen.queryByRole("status")).toBeNull();
    update([
      entry("official/unreachable", {
        status: "unknown",
        reason: "not_probed",
      }),
    ]);
    const before = listHealth.mock.calls.length;
    await act(async () => pending.resolve({ entry: unhealthy }));
    await waitFor(() =>
      expect(listHealth.mock.calls.length).toBeGreaterThan(before),
    );
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("keeps a failed request retryable and reports the error", async () => {
    const user = userEvent.setup();
    const showError = vi.spyOn(toast, "error").mockReturnValue("test");
    try {
      const { state } = renderBanner({
        bound: session({ mode: "automatic" }),
        entries: [unhealthy],
      });
      state.probeMcpHealthResult = null;
      const recheck = await screen.findByRole("button", {
        name: /重新检测|Recheck/,
      });
      await user.click(recheck);
      await waitFor(() => expect(showError).toHaveBeenCalledOnce());
      await waitFor(() => expect(recheck).toBeEnabled());
      expect(screen.getByRole("status")).toHaveTextContent(
        "mcp_http_unauthorized",
      );
      state.probeMcpHealthResult = entry("official/unreachable", {
        status: "healthy",
      });
      await user.click(recheck);
      await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
    } finally {
      showError.mockRestore();
    }
  });

  it("dismisses persistent failures until recovery, even if their order changes", async () => {
    const user = userEvent.setup();
    const other = entry("official/other", unhealthy.status);
    const { update } = renderBanner({
      bound: session({ mode: "automatic" }),
      entries: [unhealthy, other],
    });
    await user.click(
      await screen.findByRole("button", {
        name: /关闭 MCP 提示|Dismiss MCP warning/,
      }),
    );
    expect(screen.queryByRole("status")).toBeNull();
    update([other, unhealthy]);
    expect(screen.queryByRole("status")).toBeNull();
    update([]);
    update([unhealthy, other]);
    expect(await screen.findByRole("status")).toBeVisible();
  });

  it("keeps a dismissal when a failed refresh retries with the same failures", async () => {
    const user = userEvent.setup();
    const { listHealth, refresh } = renderBanner({
      bound: session({ mode: "automatic" }),
      entries: [unhealthy],
    });
    await user.click(
      await screen.findByRole("button", {
        name: /关闭 MCP 提示|Dismiss MCP warning/,
      }),
    );
    listHealth.mockRejectedValueOnce(new Error("temporary query failure"));
    await act(refresh);
    await waitFor(() =>
      expect(screen.queryByTestId("mcp-health-settled")).toBeNull(),
    );
    await act(refresh);
    await screen.findByTestId("mcp-health-settled");
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("does not silence a different session or a new failure", async () => {
    const user = userEvent.setup();
    const bound = session({ mode: "automatic" });
    const { update } = renderBanner({ bound, entries: [unhealthy] });
    const dismiss = async () =>
      user.click(
        await screen.findByRole("button", {
          name: /关闭 MCP 提示|Dismiss MCP warning/,
        }),
      );
    await dismiss();
    update([unhealthy], { ...bound, id: "session-2" });
    await dismiss();
    update([entry("official/other", unhealthy.status)], {
      ...bound,
      id: "session-2",
    });
    expect(await screen.findByRole("status")).toHaveTextContent(
      "official/other",
    );
  });

  it("reports an unreachable server in an automatically discovered session", async () => {
    renderBanner({
      plugins: [mcpPlugin("official/unreachable", "Unreachable MCP")],
      entries: [unhealthy],
      bound: session({ mode: "automatic" }),
    });

    const banner = await screen.findByRole("status");
    expect(banner).toHaveAttribute("data-mcp-health-banner", "unhealthy");
    // The member and its stable code name what the Host could not reach.
    expect(banner).toHaveTextContent("Unreachable MCP");
    expect(banner).toHaveTextContent("mcp_http_unauthorized");
    // Health is Host-observed: the text never promises in-session effect.
    expect(banner).not.toHaveTextContent(/MCP Ready/);
    expect(banner).not.toHaveTextContent(/已在会话内生效/);
  });

  it("hides an unhealthy server the session never selected", async () => {
    renderBanner({
      plugins: [mcpPlugin("official/unreachable", "Unreachable MCP")],
      entries: [unhealthy],
      bound: session({ mode: "explicit", pluginIds: ["official/other"] }),
    });

    await screen.findByTestId("mcp-health-settled");
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("shows nothing for an explicit empty selection", async () => {
    renderBanner({
      plugins: [mcpPlugin("official/unreachable", "Unreachable MCP")],
      entries: [unhealthy],
      bound: session({ mode: "explicit", pluginIds: [] }),
    });

    await screen.findByTestId("mcp-health-settled");
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("does not treat a pending probe as a failure", async () => {
    renderBanner({
      plugins: [mcpPlugin("official/pending", "Pending MCP")],
      entries: [
        entry("official/pending", {
          status: "unknown",
          reason: "not_probed",
        }),
      ],
      bound: session({ mode: "automatic" }),
    });

    await screen.findByTestId("mcp-health-settled");
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("sends the user to the configuration entry for the unreachable server", async () => {
    const user = userEvent.setup();
    const previous = useUiStore.getState();
    renderBanner({
      plugins: [mcpPlugin("official/unreachable", "Unreachable MCP")],
      entries: [unhealthy],
      bound: session({ mode: "automatic" }),
    });

    await screen.findByRole("status");
    await user.click(screen.getByRole("button", { name: /配置|Configure/ }));
    // The action is a deep link into the existing plugin configuration pane, not a second editor.
    expect(useUiStore.getState().pluginSettingsRequest).toEqual({
      kind: "configure",
      pluginId: "official/unreachable",
      displayName: "Unreachable MCP",
    });
    expect(useUiStore.getState().settingsOpen).toBe(true);

    useUiStore.setState({
      settingsOpen: previous.settingsOpen,
      pluginSettingsRequest: previous.pluginSettingsRequest,
    });
  });

  it("keeps the prompt editable and sendable while the banner is shown", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const state = createPluginMemory();
    state.installedPlugins = [
      mcpPlugin("official/unreachable", "Unreachable MCP"),
    ];
    seedMcpHealth(state, WORKSPACE_CWD, [
      entry("official/unreachable", {
        status: "unhealthy",
        error_code: "mcp_http_unauthorized",
      }),
    ]);
    const backendHandlers: TestHandlers = pluginHandlers(state);
    const client: ContractsClient = createTestClient(backendHandlers);
    const stub = createStubPlatform();
    const platform = {
      ...stub,
      locationActions: {
        ...stub.locationActions,
        resolveWorkspaceCwd: async () => WORKSPACE_CWD,
      },
    };
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    render(
      <Wrapper>
        <PlatformProvider adapter={platform}>
          <SessionMcpHealthBanner session={session({ mode: "automatic" })} />
          <Composer onSend={onSend} isResponding={false} />
        </PlatformProvider>
      </Wrapper>,
    );

    // The banner is a non-blocking status surface: the composer keeps accepting prompts.
    await screen.findByRole("status");
    const textarea = screen.getByRole("textbox");
    expect(textarea).toBeEnabled();
    await user.type(textarea, "hello{Enter}");
    expect(onSend).toHaveBeenCalledWith("hello");
  });
});

import { localModelPreview } from "./local-model-preview";
import { newAgentModel } from "./creation-model";
import { NewAgentModelDialog } from "./new-agent-model";
import { act, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import "../../i18n/i18n-instance";
import { AGENT_REF } from "../../test/agent-identity";
import { createTestClient } from "../../test/contracts-transport";
import {
  createTestQueryClient,
  renderHookWithClient,
} from "../../test/hook-harness";
import {
  agentRuntimeHandlers,
  createAgentRuntimeMemory,
} from "../../test/memory/agent-runtime";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "../../test/memory/workspaces";
import {
  agentRuntimeKeys,
  invalidateAgentCommands,
  invalidateAgentModels,
} from "../../state/data/agent-runtime";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { useAgentDiscovery } from "../../state/hooks/use-agent-discovery";
import { useWorkflowAgentModels } from "../../state/hooks/use-workflow-agent-models";

/** Mounts the chat's discovery and the editor's catalog on one cache, in either order. */
function surfaces() {
  const state = {
    ...createWorkspaceMemory(),
    ...createAgentRuntimeMemory(),
    ...createPluginMemory(),
  };
  state.projects = [{ id: "p1", name: "Ora" }];
  state.discoveredCommandsByCli = {
    [AGENT_REF.opencode]: [{ name: "review", description: "Review" }],
  };
  useWorkspaceSelectionStore.getState().selectProject("p1");
  const client = createTestClient({
    ...workspaceHandlers(state),
    ...agentRuntimeHandlers(state),
    ...pluginHandlers(state),
  });
  const discover = vi.spyOn(client.agentRuntime, "discover");
  const queryClient = createTestQueryClient();
  // The app's default, under which an answer is reused rather than refreshed on mount.
  queryClient.setDefaultOptions({ queries: { staleTime: 30_000 } });
  return {
    queryClient,
    client,
    state,
    discover,
    /** Whether each OpenCode discovery so far asked for commands. */
    asked: () =>
      discover.mock.calls
        .map(([request]) => request)
        .filter(({ agentRef }) => agentRef === AGENT_REF.opencode)
        .map(({ includeCommands }) => includeCommands),
    editor: async () => {
      const { result, unmount } = renderHookWithClient(
        useWorkflowAgentModels,
        client,
        queryClient,
      );
      await waitFor(() => {
        expect(
          result.current.modelsByCli.get(AGENT_REF.opencode)?.length,
        ).toBeGreaterThan(0);
        expect(result.current.isLoading).toBe(false);
      });
      unmount();
    },
    chat: async () => {
      const { result, unmount } = renderHookWithClient(
        () => useAgentDiscovery(AGENT_REF.opencode, "workspace-p1"),
        client,
        queryClient,
      );
      await waitFor(() =>
        expect(result.current.commands).toEqual([
          { name: "review", description: "Review" },
        ]),
      );
      unmount();
    },
  };
}

describe("the editor's model catalog and a chat's discovery", () => {
  it("can retry runtime status after a failed first read without discovering an unknown Agent", async () => {
    const { client, queryClient, asked } = surfaces();
    const getStatus = vi
      .spyOn(client.agentRuntime, "getStatus")
      .mockRejectedValueOnce(new Error("status offline"));
    const { result } = renderHookWithClient(
      useWorkflowAgentModels,
      client,
      queryClient,
    );
    await waitFor(() =>
      expect(result.current.cliStatus[AGENT_REF.opencode]?.isError).toBe(true),
    );
    expect(result.current.cliStatus[AGENT_REF.opencode]?.isLoading).toBe(false);
    expect(asked()).toEqual([]);
    act(() => result.current.refetch());
    await waitFor(() =>
      expect(result.current.modelsByCli.has(AGENT_REF.opencode)).toBe(true),
    );
    expect(getStatus).toHaveBeenCalledTimes(2);
    expect(asked()).toEqual([false]);
  });
  it.each(["ready", "unavailable"] as const)(
    "does not query a starting Agent and follows the transition to %s",
    async (next) => {
      const { client, state, queryClient, asked } = surfaces();
      const agent = AGENT_REF.opencode;
      const status = state.agentRuntimeStatuses.find(
        (s) => s.agentRef === agent,
      )!;
      status.status = "starting";
      const { result } = renderHookWithClient(
        useWorkflowAgentModels,
        client,
        queryClient,
      );
      await waitFor(() =>
        expect(result.current.agents.some((a) => a.agentRef === agent)).toBe(
          true,
        ),
      );
      await act(async () => {
        result.current.refetch();
        await queryClient.refetchQueries({ type: "active" });
      });
      expect(asked()).toEqual([]);
      expect(result.current.cliStatus[agent]?.isLoading).toBe(true);
      expect(newAgentModel(result.current, agent, undefined)).toBeUndefined();
      state.agentRuntimeStatuses = state.agentRuntimeStatuses.map((s) =>
        s.agentRef === agent ? { ...s, status: next } : s,
      );
      await act(async () => {
        await queryClient.invalidateQueries({
          queryKey: agentRuntimeKeys.agentRuntimeStatus,
        });
      });
      if (next === "ready") {
        await waitFor(() =>
          expect(newAgentModel(result.current, agent, undefined)).toBeDefined(),
        );
        expect(asked()).toEqual([false]);
      } else {
        await waitFor(() =>
          expect(result.current.cliStatus[agent]).toBeUndefined(),
        );
        expect(asked()).toEqual([]);
      }
    },
  );
  it("does not discover with an empty workspace on retry and recovers when a workspace arrives", async () => {
    const { client, state, queryClient, discover } = surfaces();
    state.projects = [];
    const { result } = renderHookWithClient(
      useWorkflowAgentModels,
      client,
      queryClient,
    );
    await waitFor(() => {
      expect(result.current.agents.length).toBeGreaterThan(0);
      expect(result.current.missingWorkspace).toBe(true);
    });
    await act(async () => {
      result.current.refetch();
      await queryClient.refetchQueries({ type: "active" });
    });
    expect(discover).not.toHaveBeenCalled();
    state.projects = [{ id: "p1", name: "Ora" }];
    await act(async () => {
      result.current.refetch();
    });
    await waitFor(() =>
      expect(result.current.modelsByCli.has(AGENT_REF.opencode)).toBe(true),
    );
    expect(
      discover.mock.calls.every(([req]) => req.workspaceId === "workspace-p1"),
    ).toBe(true);
  });
  it("waits for the preferred Agent to finish retiring a cached model", async () => {
    const { client, queryClient, discover } = surfaces();
    const { result } = renderHookWithClient(
      useWorkflowAgentModels,
      client,
      queryClient,
    );
    const agent = AGENT_REF.opencode;

    const pick = () => newAgentModel(result.current, agent, undefined)?.modelId;
    await waitFor(() => expect(pick()).toBeTruthy());
    let release!: () => void;
    const delay = new Promise<void>((resolve) => {
      release = resolve;
    });
    discover.mockImplementation(async () => {
      await delay;
      return {
        models: [
          { id: "replacement", displayName: "Replacement", default: true },
        ],
      };
    });
    let pending!: Promise<unknown>;
    act(() => {
      pending = invalidateAgentModels(queryClient, agent);
    });
    try {
      await waitFor(() => expect(queryClient.isFetching()).toBeGreaterThan(0));
      await waitFor(() => expect(pick()).toBeUndefined());
    } finally {
      await act(async () => {
        release();
        await pending;
      });
    }
    await waitFor(() => expect(pick()).toBe("replacement"));
  });
  it("keeps a preview after a failed refresh without persisting a stale default", async () => {
    const { client, queryClient, discover } = surfaces();
    const { result } = renderHookWithClient(
      useWorkflowAgentModels,
      client,
      queryClient,
    );
    const agent = AGENT_REF.opencode;
    const preview = () =>
      localModelPreview(result.current)({
        agentCli: agent,
        modelId: "retired",
        onlyAgent: true,
      });
    await waitFor(() => expect(preview()).toBeDefined());
    const previous = preview();
    discover.mockRejectedValueOnce(new Error("stale catalog"));
    await act(async () => {
      await invalidateAgentModels(queryClient, agent);
    });
    await waitFor(() =>
      expect(result.current.cliStatus[agent]?.isRefetchError).toBe(true),
    );
    expect(preview()).toEqual(previous);
    const label = previous!.label;
    const dialog = render(
      <NewAgentModelDialog catalog={result.current} finish={vi.fn()} />,
    );
    expect(screen.queryByRole("button", { name: label })).toBeNull();
    expect(newAgentModel(result.current, agent, undefined)).toBeUndefined();
    await act(async () => {
      await invalidateAgentModels(queryClient, agent);
    });
    await waitFor(() =>
      expect(newAgentModel(result.current, agent, undefined)).toBeDefined(),
    );
    dialog.rerender(
      <NewAgentModelDialog catalog={result.current} finish={vi.fn()} />,
    );
    expect(screen.getByRole("button", { name: label })).toBeVisible();
  });
  it("keeps the current catalog visible through a slow background refresh then replaces it", async () => {
    const { client, queryClient, discover } = surfaces();
    const { result, unmount, rerender } = renderHookWithClient(
      useWorkflowAgentModels,
      client,
      queryClient,
    );
    const agent = AGENT_REF.opencode;
    await waitFor(() =>
      expect(result.current.modelsByCli.get(agent)?.length).toBeGreaterThan(0),
    );
    await waitFor(() => expect(result.current.isLoading).toBe(false));
    const before = result.current.modelsByCli.get(agent);
    let release!: () => void;
    const pending = new Promise<void>((resolve) => {
      release = resolve;
    });
    discover.mockImplementationOnce(async () => {
      await pending;
      return {
        models: [{ id: "replacement", displayName: "New", default: true }],
      };
    });
    const calls = discover.mock.calls.length;
    let done: Promise<unknown> | undefined;
    try {
      act(() => {
        done = invalidateAgentModels(queryClient, agent);
      });
      await waitFor(() => expect(discover).toHaveBeenCalledTimes(calls + 1));
      rerender();
      expect(result.current.modelsByCli.get(agent)).toEqual(before);
      expect(result.current.isLoading).toBe(false);
      await act(async () => {
        release();
        await done;
      });
      await waitFor(() =>
        expect(result.current.defaultIds?.get(agent)).toBe("replacement"),
      );
      expect(
        result.current.modelsByCli.get(agent)?.map((m) => m.modelId),
      ).toEqual(["replacement"]);
    } finally {
      release();
      unmount();
    }
  });
  it("never lets a models-only answer hide the commands", async () => {
    const { editor, chat, asked } = surfaces();

    await editor();
    await chat();

    expect(asked()).toEqual([false, true]);
  });

  it("answers the editor from a chat's discovery that is still good", async () => {
    const { editor, chat, asked } = surfaces();

    await chat();
    await editor();

    expect(asked()).toEqual([true]);
  });

  it.each(["editor", "chat"] as const)(
    "does not ask the editor's agents again when Skills change after the %s asked",
    async (first) => {
      const { editor, chat, asked, queryClient } = surfaces();

      await (first === "editor" ? editor() : chat());
      await invalidateAgentCommands(queryClient, AGENT_REF.opencode);
      await editor();
      expect(asked()).toEqual([first === "chat"]);

      await chat();
      expect(asked()).toEqual([first === "chat", true]);
    },
  );

  it("asks again when the chat's discovery was outdated", async () => {
    const { editor, chat, asked, queryClient } = surfaces();

    await chat();
    await invalidateAgentModels(queryClient, AGENT_REF.opencode);
    await editor();

    expect(asked()).toEqual([true, false]);
  });
});
it("rechecks after reconnect", async () => {
  const { client, state, discover, queryClient } = surfaces();
  const agent = AGENT_REF.opencode;
  const { result } = renderHookWithClient(
    useWorkflowAgentModels,
    client,
    queryClient,
  );
  const pick = () => newAgentModel(result.current, agent, undefined)?.modelId;
  await waitFor(() => expect(pick()).toBeTruthy());
  discover.mockImplementation(async () => ({
    models: [{ id: "replacement", displayName: "Replacement", default: true }],
  }));
  for (const status of ["starting", "ready"] as const) {
    state.agentRuntimeStatuses = state.agentRuntimeStatuses.map((s) =>
      s.agentRef === agent ? { ...s, status } : s,
    );
    await act(async () => {
      await queryClient.invalidateQueries({
        queryKey: agentRuntimeKeys.agentRuntimeStatus,
      });
    });
    await waitFor(() =>
      expect(result.current.cliStatus[agent]?.isLoading).toBe(
        status === "starting",
      ),
    );
  }
  await waitFor(() => expect(pick()).toBe("replacement"));
});
it("keeps retry on workspace query failure", async () => {
  const { client, queryClient } = surfaces();
  queryClient.setDefaultOptions({ queries: { retry: false } });
  vi.spyOn(client.workspace, "list").mockRejectedValueOnce(
    new Error("offline"),
  );
  const { result } = renderHookWithClient(
    useWorkflowAgentModels,
    client,
    queryClient,
  );
  await waitFor(() =>
    expect(
      queryClient
        .getQueryCache()
        .getAll()
        .some((q) => q.state.status === "error"),
    ).toBe(true),
  );
  await waitFor(() => expect(result.current.isLoading).toBe(false));
  expect(result.current.missingWorkspace).toBe(false);
  await act(async () => {
    result.current.refetch();
  });
  await waitFor(() =>
    expect(result.current.modelsByCli.has(AGENT_REF.opencode)).toBe(true),
  );
});

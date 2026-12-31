import { act, waitFor } from "@testing-library/react";
import { createChatStore, type ChatStore } from "@ora/chat";
import type { AppEvent } from "@ora/contracts";
import { describe, expect, it, vi } from "vitest";
import { toast } from "@ora/ui";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import "../../i18n/i18n-instance";
import {
  createTestQueryClient,
  renderHookWithClient,
} from "../../test/hook-harness";
import { sessionKeys } from "../data/sessions";
import { remoteConnectionKeys } from "../data/remote-connections";
import { remoteOperationKeys } from "../data/remote-operations";
import { pluginKeys } from "../data/plugins";
import { agentRuntimeKeys } from "../data/agent-runtime";
import { mcpHealthKeys } from "../data/mcp-health";
import { workflowRunKeys } from "../data/workflow-runs";
import { useAppEvents } from "./use-app-events";

describe("useAppEvents", () => {
  it("quietly announces a model fallback once per run and destination", async () => {
    const message = vi.spyOn(toast, "message").mockReturnValue("notice");
    const client = createTestClient({
      watchAppEvents: async function* (): AsyncGenerator<AppEvent> {
        for (const [run_id, model_id] of [
          ["first", "available"],
          ["first", "available"],
          ["first", "other"],
          ["first", "available"],
          ["second", "available"],
        ] as const)
          yield {
            type: "workflow_model_switched",
            run_id,
            agent_ref: "official/example",
            model_id,
          };
      },
    });
    const { unmount } = renderHookWithClient(
      () => useAppEvents(client),
      client,
      createTestQueryClient(),
    );
    try {
      await waitFor(() => expect(message).toHaveBeenCalledTimes(3));
      expect(message.mock.calls.map(([, options]) => options?.id)).toEqual([
        "workflow-model-first",
        "workflow-model-first",
        "workflow-model-second",
      ]);
      expect(message).toHaveBeenCalledWith(
        expect.stringContaining("available"),
        expect.objectContaining({ position: "bottom-right", duration: 3500 }),
      );
    } finally {
      unmount();
      message.mockRestore();
    }
  });

  it("refetches after Ready and invalidates sessions for title events", async () => {
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    clientHandlers.watchAppEvents = async function* (
      _request,
      options,
    ): AsyncGenerator<AppEvent> {
      yield { type: "ready" };
      yield { type: "session_title_updated", session_id: "session-1" };
      await new Promise<void>((resolve) => {
        const signal = options?.signal;
        if (signal === undefined || signal.aborted) {
          resolve();
          return;
        }
        signal.addEventListener("abort", () => resolve(), { once: true });
      });
    };
    const queryClient = createTestQueryClient();
    const readSessions = vi.fn(async () => []);
    const readBindings = vi.fn(async () => ({
      type: "not_found",
      sessionId: "session-1",
    }));
    const readUnrelated = vi.fn(async () => "unrelated");
    await queryClient.fetchQuery({
      queryKey: sessionKeys.sessions,
      queryFn: readSessions,
    });
    await queryClient.fetchQuery({
      queryKey: sessionKeys.bindings("session-1"),
      queryFn: readBindings,
    });
    await queryClient.fetchQuery({
      queryKey: ["unrelated"],
      queryFn: readUnrelated,
    });
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");

    const { result, unmount } = renderHookWithClient(
      () => useAppEvents(client),
      client,
      queryClient,
    );

    await waitFor(() => expect(result.current.ready).toBe(true));
    expect(readSessions).toHaveBeenCalledTimes(2);
    expect(readBindings).toHaveBeenCalledTimes(2);
    expect(readUnrelated).toHaveBeenCalledTimes(1);
    expect(invalidate).toHaveBeenCalledWith({ queryKey: sessionKeys.sessions });

    unmount();
  });

  it("refreshes discovered commands when Skills change, or may have while disconnected", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    let disconnect = () => {};
    clientHandlers.watchAppEvents =
      async function* (): AsyncGenerator<AppEvent> {
        yield { type: "ready" };
        yield { type: "agent_models_invalidated", agent_ref: "agent-a" };
        await new Promise<void>((resolve) => {
          disconnect = resolve;
        });
      };
    const queryClient = createTestQueryClient();
    const keys = (scope: "models" | "modelsAndCommands") =>
      (["agent-a", "agent-b"] as const).map((agentRef) =>
        agentRuntimeKeys.agentDiscovery(agentRef, "workspace-1", scope),
      );
    for (const key of [...keys("models"), ...keys("modelsAndCommands")])
      queryClient.setQueryData(key, { models: [] });
    const invalidatedIn = (scope: "models" | "modelsAndCommands") =>
      keys(scope).map((key) => queryClient.getQueryState(key)?.isInvalidated);
    const invalidated = () => invalidatedIn("modelsAndCommands");

    const { unmount } = renderHookWithClient(
      () => useAppEvents(client),
      client,
      queryClient,
    );
    await waitFor(() => expect(invalidated()).toEqual([true, false]));
    expect(invalidatedIn("models")).toEqual([false, false]);

    await act(async () => {
      disconnect();
      await vi.advanceTimersByTimeAsync(1_000);
    });
    await waitFor(() => expect(invalidated()).toEqual([true, true]));
    // Skills say nothing about models, so what was discovered for models alone stays valid.
    expect(invalidatedIn("models")).toEqual([false, false]);

    unmount();
    disconnect();
    vi.useRealTimers();
  });

  it("tells the chat store which session's options changed, and has it read them again on each subscription", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    let disconnect = () => {};
    clientHandlers.watchAppEvents =
      async function* (): AsyncGenerator<AppEvent> {
        yield { type: "ready" };
        yield { type: "session_options_changed", session_id: "session-1" };
        await new Promise<void>((resolve) => {
          disconnect = resolve;
        });
      };
    const optionsChanged = vi.fn();
    const resyncOptions = vi.fn();
    const chatStore = {
      getState: () => ({ optionsChanged, resyncOptions }),
    } as unknown as ChatStore;

    const { unmount } = renderHookWithClient(
      () => useAppEvents(client, chatStore),
      client,
      createTestQueryClient(),
    );
    await waitFor(() =>
      expect(optionsChanged).toHaveBeenCalledWith("session-1"),
    );
    expect(resyncOptions).toHaveBeenCalledTimes(1);

    // Announcements made while the stream was down are lost, so the options are read again.
    await act(async () => {
      disconnect();
      await vi.advanceTimersByTimeAsync(1_000);
    });
    await waitFor(() => expect(resyncOptions).toHaveBeenCalledTimes(2));

    unmount();
    disconnect();
    vi.useRealTimers();
  });

  it("writes the options read after a resubscription into the conversation on screen", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    let disconnect = () => {};
    clientHandlers.watchAppEvents =
      async function* (): AsyncGenerator<AppEvent> {
        yield { type: "ready" };
        await new Promise<void>((resolve) => {
          disconnect = resolve;
        });
      };
    const onModel = (current: string) => [
      {
        id: "model",
        name: "Model",
        type: "select" as const,
        currentValue: current,
        options: [
          { value: "fast", name: "Fast" },
          { value: "smart", name: "Smart" },
        ],
      },
    ];
    // The session moves while the stream is down, and nothing announces it.
    let current = "fast";
    clientHandlers.getSessionOptions = async () => ({
      configOptions: onModel(current),
    });
    const chatStore = createChatStore(client.session);
    chatStore.getState().initializeSession("session-1");
    const options = () =>
      chatStore.getState().conversations["session-1"]?.configOptions;

    const { unmount } = renderHookWithClient(
      () => useAppEvents(client, chatStore),
      client,
      createTestQueryClient(),
    );
    await waitFor(() => expect(options()).toEqual(onModel("fast")));

    // Drop the stream first and let the hook handle it, then move the
    // session: only a read after resubscribing can see the new model.
    await act(async () => {
      disconnect();
      await vi.advanceTimersByTimeAsync(0);
    });
    current = "smart";
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    await waitFor(() => expect(options()).toEqual(onModel("smart")));

    unmount();
    disconnect();
    vi.useRealTimers();
  });

  it("invalidates the plugin snapshot and agent detection for lifecycle events", async () => {
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    clientHandlers.watchAppEvents = async function* (
      _request,
      options,
    ): AsyncGenerator<AppEvent> {
      yield { type: "ready" };
      yield { type: "plugin_status_changed", plugin_id: "official/example" };
      await new Promise<void>((resolve) => {
        const signal = options?.signal;
        if (signal === undefined || signal.aborted) {
          resolve();
          return;
        }
        signal.addEventListener("abort", () => resolve(), { once: true });
      });
    };
    const queryClient = createTestQueryClient();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");

    const { result, unmount } = renderHookWithClient(
      () => useAppEvents(client),
      client,
      queryClient,
    );

    await waitFor(() => expect(result.current.ready).toBe(true));
    await waitFor(() =>
      expect(invalidate).toHaveBeenCalledWith({
        queryKey: pluginKeys.installedPlugins,
      }),
    );
    expect(invalidate).toHaveBeenCalledWith({
      queryKey: agentRuntimeKeys.agentRuntimeStatus,
    });

    unmount();
  });

  it("reads the SSH connections again when the host announces a change", async () => {
    const client = createTestClient({
      watchAppEvents: async function* (
        _request,
        options,
      ): AsyncGenerator<AppEvent> {
        yield { type: "ready" };
        yield { type: "remote_connection_changed", connection_id: "c1" };
        await new Promise<void>((resolve) =>
          options?.signal?.addEventListener("abort", () => resolve(), {
            once: true,
          }),
        );
      },
    });
    const queryClient = createTestQueryClient();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    const { unmount } = renderHookWithClient(
      () => useAppEvents(client),
      client,
      queryClient,
    );
    await waitFor(() =>
      expect(invalidate).toHaveBeenCalledWith({
        queryKey: remoteConnectionKeys.all,
      }),
    );
    unmount();
  });

  it("re-queries the run detail and lists for run invalidation events", async () => {
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    clientHandlers.watchAppEvents = async function* (
      _request,
      options,
    ): AsyncGenerator<AppEvent> {
      yield { type: "ready" };
      yield { type: "workflow_run_invalidated", run_id: "run-1" };
      await new Promise<void>((resolve) => {
        const signal = options?.signal;
        if (signal === undefined || signal.aborted) {
          resolve();
          return;
        }
        signal.addEventListener("abort", () => resolve(), { once: true });
      });
    };
    const queryClient = createTestQueryClient();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");

    const { result, unmount } = renderHookWithClient(
      () => useAppEvents(client),
      client,
      queryClient,
    );

    await waitFor(() => expect(result.current.ready).toBe(true));
    // The event carries only the run id; the reaction is a re-query of the authoritative run
    // detail plus the run lists, never a write of event payload into query state.
    await waitFor(() =>
      expect(invalidate).toHaveBeenCalledWith({
        queryKey: workflowRunKeys.detail("run-1"),
      }),
    );
    expect(invalidate).toHaveBeenCalledWith({
      queryKey: workflowRunKeys.projectLists,
    });
    expect(invalidate).toHaveBeenCalledWith({
      queryKey: workflowRunKeys.workflowLists,
    });

    unmount();
  });

  it("re-queries Host MCP health for a health change event", async () => {
    const clientHandlers: TestHandlers = {};
    const client = createTestClient(clientHandlers);
    clientHandlers.watchAppEvents = async function* (
      _request,
      options,
    ): AsyncGenerator<AppEvent> {
      yield { type: "ready" };
      yield { type: "mcp_health_changed", plugin_id: "official/tavily" };
      await new Promise<void>((resolve) => {
        const signal = options?.signal;
        if (signal === undefined || signal.aborted) {
          resolve();
          return;
        }
        signal.addEventListener("abort", () => resolve(), { once: true });
      });
    };
    const queryClient = createTestQueryClient();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");

    const { result, unmount } = renderHookWithClient(
      () => useAppEvents(client),
      client,
      queryClient,
    );

    await waitFor(() => expect(result.current.ready).toBe(true));
    // The event carries identity only; the health views are re-queried rather than written from
    // the event, so a lost event can never leave a fabricated result behind.
    await waitFor(() =>
      expect(invalidate).toHaveBeenCalledWith({ queryKey: mcpHealthKeys.all }),
    );

    unmount();
  });

  it("reminds about an attention fact once, however often it is delivered", async () => {
    const clientHandlers: TestHandlers = {
      getNotificationPreferences: async () => ({
        preferences: {
          chatAndWorkflow: true,
          chatTurns: true,
          workflowAwaiting: true,
          workflowRunEnded: true,
        },
      }),
      listSessions: async () => ({
        sessions: [
          {
            id: "session-1",
            workspaceId: "workspace-1",
            title: "Agent-written title",
            agentRef: "ora-space/codex",
            status: "stopped",
            historyState: { type: "writable" },
            mcpSelection: { mode: "automatic" },
          },
        ],
      }),
      listTasks: async () => ({
        tasks: [
          {
            id: "task-1",
            projectId: "project-1",
            workspaceId: "workspace-1",
            title: "Task",
          },
        ],
      }),
      listWorkspaces: async () => ({ workspaces: [] }),
      listProjects: async () => ({
        projects: [{ id: "project-1", name: "Payments" }],
      }),
    };
    const client = createTestClient(clientHandlers);
    const fact: AppEvent = {
      type: "attention_required",
      key: "session:session-1:7",
      target: { kind: "session", sessionId: "session-1" },
      kind: "turn_completed",
    };
    clientHandlers.watchAppEvents = async function* (
      _request,
      options,
    ): AsyncGenerator<AppEvent> {
      yield { type: "ready" };
      yield fact;
      yield fact;
      // A later, distinct fact for the same target: once it shows, the duplicate has been
      // through the same steps before it.
      yield { ...fact, key: "session:session-1:9", kind: "turn_failed" };
      await new Promise<void>((resolve) => {
        const signal = options?.signal;
        if (signal === undefined || signal.aborted) {
          resolve();
          return;
        }
        signal.addEventListener("abort", () => resolve(), { once: true });
      });
    };
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const success = vi.spyOn(toast, "success").mockImplementation(() => "id");
    const error = vi.spyOn(toast, "error").mockImplementation(() => "id");

    const { result, unmount } = renderHookWithClient(
      () => useAppEvents(client),
      client,
    );

    await waitFor(() => expect(result.current.ready).toBe(true));
    await waitFor(() => expect(error).toHaveBeenCalledTimes(1));
    expect(success).toHaveBeenCalledTimes(1);
    expect(success.mock.calls[0]?.[0]).toBe("Payments");
    expect(success.mock.calls[0]?.[1]).toMatchObject({
      id: "session:session-1",
    });

    unmount();
    vi.restoreAllMocks();
  });

  it("reads operations again and follows the turns that Ora begins", async () => {
    const client = createTestClient({
      watchAppEvents: async function* (_request, options) {
        yield { type: "ready" };
        yield { type: "remote_operations_changed", session_id: "session-1" };
        yield { type: "session_turn_started", session_id: "session-2" };
        await new Promise<void>((resolve) =>
          options?.signal?.addEventListener("abort", () => resolve()),
        );
      },
    });
    const chatStore = createChatStore(client.session);
    const followTurns = vi.fn(async () => undefined);
    chatStore.setState({ followTurns });
    const queryClient = createTestQueryClient();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    const { unmount } = renderHookWithClient(
      () => useAppEvents(client, chatStore),
      client,
      queryClient,
    );
    await waitFor(() =>
      expect(followTurns).toHaveBeenCalledExactlyOnceWith("session-2"),
    );
    expect(invalidate).toHaveBeenCalledWith({
      queryKey: remoteOperationKeys.session("session-1"),
    });
    unmount();
  });
});

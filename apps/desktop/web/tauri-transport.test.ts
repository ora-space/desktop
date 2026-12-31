import { describe, expect, it, vi } from "vitest";
import { LocalTransportError, RemoteContractError } from "@ora/contracts";
import type {
  GetWorkspaceDiffRequest,
  GetWorkspaceDiffResponse,
} from "@ora/contracts";
import { createTauriTransport } from "./tauri-transport";

describe("createTauriTransport", () => {
  it("rejects unknown operations without invoking a command", async () => {
    const invoke = vi.fn();
    const transport = createTauriTransport(invoke);
    const request = { operationName: "notDeclared", request: {} };
    await expect(transport.send(request)).rejects.toBeInstanceOf(
      LocalTransportError,
    );
    await expect(
      transport.stream(request)[Symbol.asyncIterator]().next(),
    ).rejects.toBeInstanceOf(LocalTransportError);
    expect(invoke).not.toHaveBeenCalled();
  });

  it("does not create a pre-cancelled stream", async () => {
    const invoke = vi.fn();
    const controller = new AbortController();
    controller.abort();
    const stream = createTauriTransport(invoke).stream(
      { operationName: "watchAppEvents", request: {} },
      { signal: controller.signal },
    );
    await expect(stream[Symbol.asyncIterator]().next()).rejects.toMatchObject({
      kind: "cancelled",
    });
    expect(invoke).not.toHaveBeenCalled();
  });

  it("signals cancellation while startup is pending and settles without yielding late data", async () => {
    let resolveStartup!: () => void;
    const startup = new Promise<void>((resolve) => {
      resolveStartup = resolve;
    });
    const channel: { onmessage: (frame: unknown) => void } = {
      onmessage: () => undefined,
    };
    const invoke = vi.fn().mockImplementation(async (command: string) => {
      if (command === "stream_contract") await startup;
    });
    const controller = new AbortController();
    const stream = createTauriTransport(invoke, () => channel).stream(
      { operationName: "watchAppEvents", request: {} },
      { signal: controller.signal },
    );
    const pending = stream[Symbol.asyncIterator]().next();
    const rejected = expect(pending).rejects.toMatchObject({
      kind: "cancelled",
    });
    controller.abort();
    const id = invoke.mock.calls[0]?.[1]?.streamCallId;
    expect(id).toEqual(expect.any(String));
    expect(invoke).toHaveBeenCalledWith("cancel_contract_stream", {
      streamCallId: id,
    });
    channel.onmessage({ type: "data", data: "late" });
    resolveStartup();
    await rejected;
    expect(invoke).toHaveBeenLastCalledWith("cancel_contract_stream", {
      streamCallId: id,
    });
  });

  it("preserves the request id on a terminal stream failure and releases the stream", async () => {
    const payload = {
      code: "internal_error",
      params: {},
      requestId: "550e8400-e29b-41d4-a716-446655440000",
    };
    const invoke = vi
      .fn()
      .mockImplementation(
        async (command: string, args: Record<string, unknown>) => {
          if (command === "stream_contract") {
            const channel = args.onEvent as {
              onmessage: (frame: unknown) => void;
            };
            channel.onmessage({ type: "error", error: payload });
            channel.onmessage({ type: "end" });
          }
        },
      );
    const stream = createTauriTransport(invoke, () => ({
      onmessage: () => undefined,
    })).stream({ operationName: "watchAppEvents", request: {} });
    const iterator = stream[Symbol.asyncIterator]();
    await expect(iterator.next()).rejects.toMatchObject({
      rawPayload: payload,
    });
    await expect(iterator.next()).resolves.toEqual({
      done: true,
      value: undefined,
    });
    expect(invoke).toHaveBeenLastCalledWith(
      "cancel_contract_stream",
      expect.any(Object),
    );
  });

  it("maps supported operations and forwards the complete request", async () => {
    const invoke = vi.fn().mockResolvedValue({ projects: [] });
    const transport = createTauriTransport(invoke, () => ({
      onmessage: () => undefined,
    }));
    const request = {
      operationName: "listProjects",
      request: {},
    };

    await expect(transport.send(request)).resolves.toEqual({ projects: [] });
    expect(invoke).toHaveBeenCalledWith("list_projects", { request: {} });
  });

  it("maps workspace listing to the Desktop command", async () => {
    const response = { workspaces: [] };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "listWorkspaces",
        request: {},
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("list_workspaces", { request: {} });
  });

  it("maps workflow run rename to the Desktop command", async () => {
    const response = { workflowRun: {} };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "renameWorkflowRun",
        request: {},
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("rename_workflow_run", {
      request: {},
    });
  });

  it("maps installed plugin discovery to the Desktop snapshot command", async () => {
    const response = { plugins: [] };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "listInstalledPlugins",
        request: {},
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("list_installed_plugins", {
      request: {},
    });
  });
  it("maps available plugin discovery to the Desktop registry command", async () => {
    const response = { updatedAt: 0n, plugins: [] };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "listAvailablePlugins",
        request: {},
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("list_available_plugins", {
      request: {},
    });
  });
  it("maps marketplace sync to the Desktop registry command", async () => {
    const response = { updatedAt: 0n, plugins: [] };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "syncAvailablePlugins",
        request: {},
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("sync_available_plugins", {
      request: {},
    });
  });
  it("reads a marketplace plugin README through the Desktop plugin command", async () => {
    const response = { readme: "# Weather" };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "readPluginReadme",
        request: { pluginId: "official/weather" },
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("read_plugin_readme", {
      request: { pluginId: "official/weather" },
    });
  });
  it("lists marketplace sources through the Desktop plugin command", async () => {
    const response = { sources: [] };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "listMarketplaceSources",
        request: {},
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("list_marketplace_sources", {
      request: {},
    });
  });
  it("maps marketplace install to the Desktop plugin command", async () => {
    const response = { pluginId: "official/weather" };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "installPlugin",
        request: { pluginId: "official/weather" },
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("install_plugin", {
      request: { pluginId: "official/weather" },
    });
  });
  it("maps marketplace plugin updates to the Desktop plugin command", async () => {
    const response = { pluginId: "official/weather" };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "updatePlugin",
        request: { pluginId: "official/weather" },
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("update_plugin", {
      request: { pluginId: "official/weather" },
    });
  });
  it("maps local archive import to the Desktop plugin command", async () => {
    const response = { pluginId: "official/weather" };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "importPlugin",
        request: { path: "C:/downloads/weather.orax" },
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("import_plugin", {
      request: { path: "C:/downloads/weather.orax" },
    });
  });
  it("maps workspace directory reads to the dedicated desktop command", async () => {
    const response = { path: "src", entries: [] };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "listWorkspaceDirectory",
        request: { taskId: "task-1", path: "src" },
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("list_workspace_directory", {
      request: { taskId: "task-1", path: "src" },
    });
  });

  it("maps workspace diff reads to the shared desktop backend command", async () => {
    const response: GetWorkspaceDiffResponse = {
      kind: "patch",
      contextLimited: false,
      baseCommitId: "base",
      headCommitId: "head",
      patch: "diff --git a/README.md b/README.md",
    };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);
    const request: GetWorkspaceDiffRequest = {
      workspaceId: "workspace-1",
      scope: "branch",
      selection: { kind: "patch" },
    };

    await expect(
      transport.send({
        operationName: "getWorkspaceDiff",
        request,
      }),
    ).resolves.toEqual(response);
    expect(invoke).toHaveBeenCalledWith("get_workspace_diff", { request });
  });

  it.each([
    [
      "switchSessionAgent",
      "switch_session_agent",
      { sessionId: "s1", agentRef: "ora-space.claude" },
    ],
    ["resumeSessionHistory", "resume_session_history", { sessionId: "s1" }],
    [
      "branchSession",
      "branch_session",
      { sessionId: "s1", forkFromSeq: 4, cutoffSeq: 4, forkKind: "after_turn" },
    ],
    [
      "checkSessionBranchRisk",
      "check_session_branch_risk",
      { sessionId: "s1", cutoffSeq: 4 },
    ],
    [
      "discardUnacceptedBranch",
      "discard_unaccepted_branch",
      { sessionId: "s1" },
    ],
    ["prepareAgentImport", "prepare_agent_import", { content: "# Role" }],
    [
      "commitAgentImport",
      "commit_agent_import",
      {
        content: "# Role",
        decision: null,
        expectedAgentId: null,
        expectedUpdatedAt: null,
      },
    ],
    ["listWorkflows", "list_workflows", {}],
    ["getDraft", "get_workflow_draft", { workflowId: "wf-1" }],
    [
      "createWorkflowRun",
      "create_workflow_run",
      { workflowId: "wf-1", projectId: "project-1", locale: "zh-CN" },
    ],
    ["listWorkflowNodeRuns", "list_workflow_node_runs", { runId: "run-1" }],
  ] as const)(
    "routes %s to its desktop command",
    async (operationName, command, request) => {
      const invoke = vi.fn().mockResolvedValue({});
      const transport = createTauriTransport(invoke, () => ({
        onmessage: () => undefined,
      }));

      await transport.send({
        operationName,
        request,
      });

      expect(invoke).toHaveBeenCalledWith(command, { request });
    },
  );

  it("maps task workspaces to their Desktop command", async () => {
    const invoke = vi.fn().mockResolvedValueOnce({
      rootPath: "C:/repo/.ora-worktrees/task-1",
      branchName: "ora/task-1",
    });
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "getTaskWorkspace",
        request: { taskId: "task-1" },
      }),
    ).resolves.toMatchObject({ branchName: "ora/task-1" });
    expect(invoke).toHaveBeenCalledWith("get_task_workspace", {
      request: { taskId: "task-1" },
    });
  });

  it("maps runtime log-level reads and updates to Desktop commands", async () => {
    const response = {
      configuredLevel: "debug",
      effectiveLevel: "debug",
    };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "getRuntimeLogLevel",
        request: {},
      }),
    ).resolves.toEqual(response);
    await expect(
      transport.send({
        operationName: "setRuntimeLogLevel",
        request: { level: "debug" },
      }),
    ).resolves.toEqual(response);

    expect(invoke).toHaveBeenNthCalledWith(1, "get_runtime_log_level", {
      request: {},
    });
    expect(invoke).toHaveBeenNthCalledWith(2, "set_runtime_log_level", {
      request: { level: "debug" },
    });
  });

  it("maps developer-mode reads and updates to Desktop commands", async () => {
    const response = { enabled: true };
    const invoke = vi.fn().mockResolvedValue(response);
    const transport = createTauriTransport(invoke);

    await expect(
      transport.send({
        operationName: "getDeveloperMode",
        request: {},
      }),
    ).resolves.toEqual(response);
    await expect(
      transport.send({
        operationName: "setDeveloperMode",
        request: { enabled: true },
      }),
    ).resolves.toEqual(response);

    expect(invoke).toHaveBeenNthCalledWith(1, "get_developer_mode", {
      request: {},
    });
    expect(invoke).toHaveBeenNthCalledWith(2, "set_developer_mode", {
      request: { enabled: true },
    });
  });

  it("normalizes structured command errors", async () => {
    const invoke = vi.fn().mockRejectedValue({
      code: "project_not_found",
      params: {},
      requestId: "550e8400-e29b-41d4-a716-446655440000",
    });
    const transport = createTauriTransport(invoke);

    try {
      await transport.send({
        operationName: "getProject",
        request: { projectId: "project-1" },
      });
      throw new Error("expected transport to reject");
    } catch (error) {
      expect(error).toBeInstanceOf(RemoteContractError);
      expect(error).toMatchObject({
        code: "project_not_found",
        rawPayload: {
          code: "project_not_found",
          params: {},
          requestId: "550e8400-e29b-41d4-a716-446655440000",
        },
      });
    }
  });

  it("starts channel streams lazily and forwards ordered data until end", async () => {
    const invoke = vi
      .fn()
      .mockImplementation(
        async (command: string, args: Record<string, unknown>) => {
          if (command === "stream_contract") {
            const channel = args.onEvent as {
              onmessage: (frame: unknown) => void;
            };
            queueMicrotask(() => {
              channel.onmessage({ type: "data", data: { value: 1 } });
              channel.onmessage({ type: "end" });
            });
          }
        },
      );
    const transport = createTauriTransport(invoke, () => ({
      onmessage: () => undefined,
    }));
    const stream = transport.stream<{ value: number }>({
      operationName: "loadSession",
      request: { sessionId: "session-1" },
    });

    expect(invoke).not.toHaveBeenCalled();
    const events = [];
    for await (const event of stream) events.push(event);

    expect(events).toEqual([{ value: 1 }]);
    expect(invoke).toHaveBeenCalledWith(
      "stream_contract",
      expect.objectContaining({
        operationName: "loadSession",
        request: { sessionId: "session-1" },
      }),
    );
    expect(invoke).toHaveBeenCalledWith(
      "cancel_contract_stream",
      expect.any(Object),
    );
    expect(() => stream[Symbol.asyncIterator]()).toThrowError(
      expect.objectContaining({ kind: "stream_already_consumed" }),
    );
  });

  it("fails a channel stream when a runaway producer exceeds the safety ceiling", async () => {
    const invoke = vi
      .fn()
      .mockImplementation(
        async (command: string, args: Record<string, unknown>) => {
          if (command === "stream_contract") {
            const channel = args.onEvent as {
              onmessage: (frame: unknown) => void;
            };
            for (let index = 0; index < 4097; index += 1) {
              channel.onmessage({ type: "data", data: { index } });
            }
          }
        },
      );
    const stream = createTauriTransport(invoke, () => ({
      onmessage: () => undefined,
    })).stream({
      operationName: "promptSession",
      request: {
        sessionId: "session-1",
        prompt: [{ type: "text", text: "hello" }],
      },
    });

    await expect(async () => {
      for await (const event of stream) {
        // The transport detects overflow before yielding buffered business events.
        void event;
      }
    }).rejects.toBeInstanceOf(LocalTransportError);
  });

  it("unpacks batch frames in order and replenishes credits via ack_contract_stream", async () => {
    const acks: Array<{ streamCallId: string; credits: number }> = [];
    const invoke = vi
      .fn()
      .mockImplementation(
        async (command: string, args: Record<string, unknown>) => {
          if (command === "stream_contract") {
            const channel = args.onEvent as {
              onmessage: (frame: unknown) => void;
            };
            queueMicrotask(() => {
              const firstBatch = Array.from({ length: 64 }, (_, i) => i);
              const secondBatch = Array.from({ length: 64 }, (_, i) => i + 64);
              const thirdBatch = Array.from({ length: 32 }, (_, i) => i + 128);
              channel.onmessage({ type: "batch", items: firstBatch });
              channel.onmessage({ type: "batch", items: secondBatch });
              channel.onmessage({ type: "batch", items: thirdBatch });
              channel.onmessage({ type: "end" });
            });
          } else if (command === "ack_contract_stream") {
            acks.push({
              streamCallId: args.streamCallId as string,
              credits: args.credits as number,
            });
          }
        },
      );
    const transport = createTauriTransport(invoke, () => ({
      onmessage: () => undefined,
    }));
    const stream = transport.stream<number>({
      operationName: "loadSession",
      request: { sessionId: "session-batch" },
    });

    const received: number[] = [];
    for await (const event of stream) received.push(event);

    expect(received).toEqual(Array.from({ length: 160 }, (_, i) => i));
    expect(acks).toEqual([{ streamCallId: expect.any(String), credits: 128 }]);
  });

  it("wakes a blocked consumer when a credit acknowledgement fails", async () => {
    let failAcknowledgement!: (error: Error) => void;
    const acknowledgement = new Promise<void>((_resolve, reject) => {
      failAcknowledgement = reject;
    });
    const invoke = vi
      .fn()
      .mockImplementation(
        async (command: string, args: Record<string, unknown>) => {
          if (command === "stream_contract") {
            const channel = args.onEvent as {
              onmessage: (frame: unknown) => void;
            };
            channel.onmessage({
              type: "batch",
              items: Array.from({ length: 128 }, (_, index) => index),
            });
          } else if (command === "ack_contract_stream") {
            return acknowledgement;
          }
        },
      );
    const transport = createTauriTransport(invoke, () => ({
      onmessage: () => undefined,
    }));
    const stream = transport.stream<number>({
      operationName: "loadSession",
      request: { sessionId: "s" },
    });
    const iterator = stream[Symbol.asyncIterator]();
    for (let index = 0; index < 128; index += 1) {
      expect(await iterator.next()).toEqual({ done: false, value: index });
    }
    const waiting = iterator.next();
    const failure = expect(waiting).rejects.toMatchObject({
      kind: "tauri_invoke_failure",
    });
    expect(invoke).toHaveBeenLastCalledWith("ack_contract_stream", {
      streamCallId: expect.any(String),
      credits: 128,
    });
    failAcknowledgement(new Error("IPC failed"));
    await failure;
    expect(invoke).toHaveBeenLastCalledWith("cancel_contract_stream", {
      streamCallId: expect.any(String),
    });
  });

  it("resumes long prompt delivery with bounded credit grants", async () => {
    const events = Array.from({ length: 5000 }, (_, index) => index);
    let offset = 0;
    let channel: { onmessage: (frame: unknown) => void };
    const deliver = (credits: number) => {
      const end = Math.min(offset + credits, events.length);
      while (offset < end) {
        const items = events.slice(offset, Math.min(offset + 64, end));
        channel.onmessage({ type: "batch", items });
        offset += items.length;
      }
      if (offset === events.length) channel.onmessage({ type: "end" });
    };
    const invoke = vi
      .fn()
      .mockImplementation(
        async (command: string, args: Record<string, unknown>) => {
          if (command === "stream_contract") {
            channel = args.onEvent as typeof channel;
            deliver(512);
          } else if (command === "ack_contract_stream") {
            expect(args.credits).toBe(128);
            deliver(Number(args.credits));
          }
        },
      );
    const transport = createTauriTransport(invoke, () => ({
      onmessage: () => undefined,
    }));
    const received: number[] = [];
    const stream = transport.stream<number>({
      operationName: "promptSession",
      request: { sessionId: "s", prompt: [] },
    });
    const iterator = stream[Symbol.asyncIterator]();
    expect(await iterator.next()).toEqual({ value: 0, done: false });
    expect(offset).toBe(512);
    expect(invoke).toHaveBeenCalledTimes(1);
    received.push(0);
    for (
      let next = await iterator.next();
      !next.done;
      next = await iterator.next()
    ) {
      received.push(next.value);
    }
    expect(received).toEqual(events);
    expect(invoke).toHaveBeenLastCalledWith("cancel_contract_stream", {
      streamCallId: expect.any(String),
    });
  });

  it("stress: handles 50 concurrent high-throughput streams under credit flow control without overflow", async () => {
    const STREAM_COUNT = 50;
    const EVENTS_PER_STREAM = 2_000;
    const INITIAL_CREDITS = 512;
    const BATCH_SIZE = 64;

    const states = new Map<
      string,
      {
        channel: { onmessage: (frame: unknown) => void };
        credits: number;
        nextIndex: number;
        ended: boolean;
      }
    >();

    const pump = (streamCallId: string) => {
      const state = states.get(streamCallId);
      if (!state || state.ended) return;
      while (state.credits > 0 && state.nextIndex < EVENTS_PER_STREAM) {
        const count = Math.min(
          BATCH_SIZE,
          state.credits,
          EVENTS_PER_STREAM - state.nextIndex,
        );
        const items: number[] = [];
        for (let i = 0; i < count; i += 1) {
          items.push(state.nextIndex + i);
        }
        state.nextIndex += count;
        state.credits -= count;
        state.channel.onmessage({ type: "batch", items });
      }
      if (state.nextIndex >= EVENTS_PER_STREAM && !state.ended) {
        state.ended = true;
        state.channel.onmessage({ type: "end" });
      }
    };

    const invoke = vi
      .fn()
      .mockImplementation(
        async (command: string, args: Record<string, unknown>) => {
          const streamCallId = args.streamCallId as string;
          if (command === "stream_contract") {
            const channel = args.onEvent as {
              onmessage: (frame: unknown) => void;
            };
            states.set(streamCallId, {
              channel,
              credits: INITIAL_CREDITS,
              nextIndex: 0,
              ended: false,
            });
            // Simulate backend pushing initial window immediately before invoke resolves.
            pump(streamCallId);
          } else if (command === "ack_contract_stream") {
            const state = states.get(streamCallId);
            if (state) {
              state.credits += args.credits as number;
              queueMicrotask(() => pump(streamCallId));
            }
          } else if (command === "cancel_contract_stream") {
            states.delete(streamCallId);
          }
        },
      );

    const transport = createTauriTransport(invoke, () => ({
      onmessage: () => undefined,
    }));

    const results = await Promise.all(
      Array.from({ length: STREAM_COUNT }, async (_, streamIndex) => {
        const stream = transport.stream<number>({
          operationName: "loadSession",
          request: { sessionId: `workflow-session-${streamIndex}` },
        });
        let expected = 0;
        for await (const value of stream) {
          expect(value).toBe(expected);
          expected += 1;
        }
        return expected;
      }),
    );

    expect(results).toEqual(Array(STREAM_COUNT).fill(EVENTS_PER_STREAM));
  });
});

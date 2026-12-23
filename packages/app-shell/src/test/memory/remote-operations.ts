import type { ChatToolCall } from "@ora/chat";
import type {
  ListRemoteOperationsResponse,
  RemoteCall,
  RemoteNews,
  RemoteOperation,
  RemoteOutput,
  StopRemoteOperationRequest,
} from "@ora/contracts";
import type { TestHandlers } from "../contracts-transport";

/** A background command on a server that is still running, unless a test says otherwise. */
export function serverCommand(
  changes: Partial<RemoteOperation> = {},
): RemoteOperation {
  return {
    id: "operation-1",
    sessionId: "session-1",
    subject: {
      kind: "command",
      command: "make test",
      directory: "/srv/app",
      background: true,
    },
    state: { kind: "running" },
    processes: [],
    mayRun: true,
    stop: null,
    createdAt: 1000,
    finishedAt: null,
    ...changes,
  };
}

/** The same command after it has ended well. */
export function endedCommand(
  changes: Partial<RemoteOperation> = {},
): RemoteOperation {
  return serverCommand({
    state: { kind: "exited", end: { kind: "code", value: 0 } },
    mayRun: false,
    finishedAt: 3000,
    ...changes,
  });
}

/** The card of a call on a server as the backend describes it. */
export function serverCall(
  call: Partial<RemoteCall>,
  tool: Partial<ChatToolCall> = {},
): ChatToolCall {
  const facts: RemoteCall = {
    tool: "exec",
    server: "server-b",
    operation: null,
    refusal: null,
    belongsTo: null,
    ...call,
  };
  return {
    kind: "toolCall",
    id: "call-1",
    title: "make test",
    toolKind: "execute",
    status: "completed",
    content: [],
    locations: [],
    createdAt: 10,
    updatedAt: 20,
    metadata: { "ora/remote-call": facts },
    ...tool,
  };
}

/** What marks a piece of a user turn as Ora's news about an operation. */
export function newsMetadata(
  operation: RemoteOperation,
  output = "",
): { "ora/remote-news": RemoteNews } {
  const topic = { kind: "operation", operation, output } as const;
  return { "ora/remote-news": { server: "server-b", topic } };
}

/** What the host knows about the agent's work on servers. */
export interface RemoteOperationMemoryState {
  answer: ListRemoteOperationsResponse;
  continued: string[];
  output: RemoteOutput;
  stops: StopRemoteOperationRequest[];
  /** False while the server cannot be asked. */
  isCertain: boolean;
}

/** Creates an independent memory in which nothing has been started. */
export function createRemoteOperationMemory(): RemoteOperationMemoryState {
  return {
    answer: {
      server: "server-b",
      operations: [],
      handedOver: [],
      skillLoads: [],
      untoldUnknown: [],
      checkProblem: null,
      instructionsProblem: null,
      toolsMissed: false,
      waitsForUser: false,
    },
    continued: [],
    output: { kind: "none" },
    stops: [],
    isCertain: true,
  };
}

/** Registers the operations on servers. */
export function remoteOperationHandlers(state: {
  remoteOperations: RemoteOperationMemoryState;
}) {
  const { remoteOperations } = state;
  return {
    listRemoteOperations: async () => remoteOperations.answer,
    continueRemoteSession: async ({ sessionId }) => {
      remoteOperations.continued.push(sessionId);
      remoteOperations.answer = {
        ...remoteOperations.answer,
        waitsForUser: false,
      };
      return {};
    },
    readRemoteOutput: async () => ({ output: remoteOperations.output }),
    stopRemoteOperation: async (request) => {
      remoteOperations.stops.push(request);
      const { answer } = remoteOperations;
      remoteOperations.answer = {
        ...answer,
        operations: answer.operations.map((operation) =>
          operation.id === request.operationId
            ? { ...operation, stop: { by: "user", pending: true } }
            : operation,
        ),
      };
      return {};
    },
    listRunningRemoteOperations: async () => ({
      operations: remoteOperations.answer.operations.filter(
        (operation) => operation.mayRun,
      ),
      isCertain: remoteOperations.isCertain,
    }),
  } satisfies TestHandlers;
}

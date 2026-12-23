import type { ChatToolCall } from "@ora/chat";
import type {
  ListRemoteOperationsResponse,
  RemoteCall,
  RemoteNews,
  RemoteOperation,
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
}

/** Creates an independent memory in which nothing has been started. */
export function createRemoteOperationMemory(): RemoteOperationMemoryState {
  return {
    answer: {
      server: "server-b",
      operations: [],
      untoldUnknown: [],
      checkProblem: null,
      instructionsProblem: null,
      waitsForUser: false,
    },
    continued: [],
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
  } satisfies TestHandlers;
}

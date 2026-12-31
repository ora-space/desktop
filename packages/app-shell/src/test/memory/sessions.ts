import { type Session } from "@ora/contracts";
import type { TestHandlers } from "../contracts-transport";
import { nextId } from "./records";
import {
  createAgentModelMemory,
  type AgentModelMemoryState,
} from "./agent-models";

/** Mutable records owned by the sessions test adapter. */
export interface SessionMemoryState extends AgentModelMemoryState {
  sessions: Session[];
}

/** Creates an independent sessions memory fixture. */
export function createSessionMemory(): SessionMemoryState {
  return { sessions: [], ...createAgentModelMemory() };
}

/** Registers only the sessions operations explicitly requested by a fixture. */
export function sessionHandlers(state: SessionMemoryState) {
  return {
    listManaged: async () => ({
      autoAllowSessionIds: [],
      chats: [],
      permissions: [],
    }),
    discoverManaged: async () => ({ models: [], commands: [] }),
    listSessions: async () => ({ sessions: [...state.sessions] }),
    getSession: async (req) => ({
      session: state.sessions.find((s) => s.id === req.sessionId)!,
    }),
    startSession: async (req) => {
      const sessionId = nextId("s", state.sessions.length);
      const perCli = state.agentModelsByCli?.[req.agentRef];
      const configOptions = structuredClone(
        perCli === undefined ? state.configOptions : (perCli ?? []),
      );
      if (req.model !== null) {
        const option = configOptions.find(
          (candidate) =>
            candidate.type === "select" && candidate.category === "model",
        );
        if (option?.type === "select") option.currentValue = req.model;
      }
      const session: Session = {
        id: sessionId,
        workspaceId: req.workspaceId,
        agentRef: req.agentRef,
        status: "running",
        title: null,
        historyState: { type: "writable" },
        mcpSelection: { mode: "automatic" },
      };
      state.sessions.push(session);
      return { session, availableCommands: [], configOptions };
    },
    setSessionConfig: async () => ({}),
    // A running session has a provider and is on the fixture's options; a stopped one has none.
    getSessionOptions: async (req) => {
      const session = state.sessions.find((s) => s.id === req.sessionId);
      return {
        configOptions:
          session?.status === "running" ? state.configOptions : null,
      };
    },
    switchSessionAgent: async (req) => {
      const session = state.sessions.find(
        (candidate) => candidate.id === req.sessionId,
      )!;
      session.agentRef = req.agentRef;
      return {
        session,
        availableCommands: [],
        configOptions: state.configOptions,
      };
    },
    resumeSessionHistory: async (req) => {
      const session = state.sessions.find(
        (candidate) => candidate.id === req.sessionId,
      )!;
      session.historyState = { type: "writable" };
      return { session };
    },
    loadSession: async function* () {
      yield { type: "completed" as const };
    },
    promptSession: async function* () {
      yield { type: "completed" as const, stopReason: "end_turn" as const };
    },
    respondToSessionPermission: async () => ({}),
    cancelSessionPrompt: async () => ({}),
    stopSession: async (req) => {
      const session = state.sessions.find(
        (candidate) => candidate.id === req.sessionId,
      )!;
      session.status = "stopped";
      return { session };
    },
    deleteSession: async (req) => {
      const idx = state.sessions.findIndex((s) => s.id === req.sessionId);
      if (idx >= 0) state.sessions.splice(idx, 1);
      return { sessionId: req.sessionId };
    },
    renameSession: async (req) => {
      const idx = state.sessions.findIndex((s) => s.id === req.sessionId);
      const current = state.sessions[idx]!;
      const session = { ...current, title: req.title };
      state.sessions[idx] = session;
      return { session };
    },
    branchSession: async (req) => {
      const parent = state.sessions.find(
        (candidate) => candidate.id === req.sessionId,
      )!;
      const sessionId = nextId("s", state.sessions.length);
      const session: Session = {
        ...parent,
        id: sessionId,
        rootSessionId: parent.rootSessionId ?? parent.id,
        parentSessionId: parent.id,
        forkFromSeq: req.forkFromSeq,
        cutoffSeq: req.cutoffSeq,
        forkMode: "transcript_rebuild",
        forkKind: req.forkKind,
        sourceRanges:
          req.cutoffSeq > 1
            ? [
                {
                  sourceSessionId: parent.id,
                  startSeq: 1,
                  endSeq: req.cutoffSeq,
                },
              ]
            : [],
      };
      state.sessions.push(session);
      return {
        session,
        availableCommands: [],
        configOptions: state.configOptions,
        inheritedModel: null,
        warnings: ["skill_reselect_required"],
      };
    },
    checkSessionBranchRisk: async () => ({
      workspaceStatus: "clean",
      hasToolsAfterFork: false,
      requiresConfirmation: false,
    }),
    discardUnacceptedBranch: async (req) => {
      const index = state.sessions.findIndex(
        (candidate) => candidate.id === req.sessionId,
      );
      if (index < 0) return { discarded: false };
      state.sessions.splice(index, 1);
      return { discarded: true };
    },
  } satisfies TestHandlers;
}

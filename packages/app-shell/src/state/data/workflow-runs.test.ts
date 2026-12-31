import { QueryClient } from "@tanstack/react-query";
import { mockWorkflowKeys } from "./mock-workflows";
import { waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import {
  renderHookWithClient,
  createTestQueryClient,
} from "../../test/hook-harness";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { createWorkspaceMemory } from "../../test/memory/workspaces";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import {
  createWorkflowRunMemory,
  workflowRunHandlers,
} from "../../test/memory/workflow-runs";
import "../../i18n/i18n-instance";
import { useWorkspaceSelectionStore } from "../stores/workspace-selection-store";
import {
  buildDisplayRun,
  workflowRunKeys,
  useDeleteWorkflowRun,
  useRealWorkflowRun,
  useRenameWorkflowRun,
  useWorkflowRunsByProject,
} from "./workflow-runs";

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return {
    ...createWorkspaceMemory(),
    ...createWorkflowMemory(),
    ...createWorkflowRunMemory(),
  };
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    ...workflowHandlers(state),
    ...workflowRunHandlers(state),
  };
}

beforeEach(() => {
  useWorkspaceSelectionStore.getState().clearSelection();
});

/** Seeds one persisted run and its run-task for hook tests. */
function seededState(): FixtureState {
  const state = createFixtureState();
  state.workflowRuns = [
    {
      id: "run-1",
      projectId: "p1",
      workflowId: "workflow-a",
      snapshotId: "snap-1",
      version: "v1",
      name: "审查流程 1",
      status: "pending",
      workspaceId: "workspace-t1",
      createdAt: 1n,
      updatedAt: 1n,
    },
  ];
  state.tasks = [
    {
      id: "t1",
      projectId: "p1",
      workspaceId: "workspace-t1",
      title: "审查流程 1",
    },
  ];
  return state;
}

const GRAPH = JSON.stringify({
  nodes: [
    {
      id: "start",
      type: "workflow",
      position: { x: 0, y: 0 },
      data: { kind: "start", title: "开始", description: "" },
    },
    {
      id: "explore",
      type: "workflow",
      position: { x: 200, y: 0 },
      data: { kind: "agent", title: "探索", description: "" },
    },
  ],
  edges: [{ id: "e1", source: "start", target: "explore" }],
  viewport: { x: 32, y: 32, zoom: 1 },
  description: "审查流程",
});

/** An iteration graph: the region member `fix` runs once per round inside `iter`. */
const ITERATION_GRAPH = JSON.stringify({
  nodes: [
    {
      id: "start",
      type: "workflow",
      position: { x: 0, y: 0 },
      data: {
        kind: "start",
        title: "开始",
        description: "",
        inputVariables: [{ name: "prs", valueType: "array[object]" }],
      },
    },
    {
      id: "iter",
      type: "workflow",
      position: { x: 200, y: 0 },
      data: {
        kind: "iteration",
        title: "迭代",
        description: "",
        iterationConfig: {
          iteratorSelector: ["start", "prs"],
          collectSelector: ["fix", "output"],
          errorStrategy: "continue",
          maxIterations: 10,
        },
      },
    },
    {
      id: "fix",
      type: "workflow",
      parentId: "iter",
      position: { x: 40, y: 160 },
      data: { kind: "agent", title: "修复", description: "" },
    },
  ],
  edges: [
    { id: "e1", source: "start", target: "iter" },
    { id: "e2", source: "iter", target: "fix" },
  ],
  viewport: { x: 0, y: 0, zoom: 1 },
  description: "迭代流程",
});

describe("buildDisplayRun iteration projection", () => {
  /** A run whose region member executed two rounds: round 0 succeeded, round 1 failed. */
  const detail = {
    run: {
      id: "run-2",
      workspaceId: "workspace-t1",
      workflowId: "workflow-a",
      snapshotId: "snap-2",
      name: "迭代流程",
      status: "running",
      state: '{"current_nodes":["iter"]}',
      input: null,
      startedAt: 1n,
      finishedAt: null,
      createdAt: 1n,
      updatedAt: 5n,
    },
    name: "迭代流程",
    projectId: "p1",
    variables: [],
    conditionDecisions: {},
    nodes: [
      {
        nodeId: "start",
        status: "succeeded",
        startedAt: 1n,
        finishedAt: 2n,
        error: null,
        output: null,
        payload: null,
        iteration: null,
      },
      {
        nodeId: "iter",
        status: "running",
        startedAt: 2n,
        finishedAt: null,
        error: null,
        output: null,
        payload: null,
        iteration: null,
      },
      {
        nodeId: "fix",
        id: "fix-attempt-0",
        status: "succeeded",
        startedAt: 3n,
        finishedAt: 4n,
        error: null,
        output: "fixed round 0",
        payload: null,
        iteration: 0,
      },
      {
        nodeId: "fix",
        id: "fix-attempt-1",
        status: "failed",
        startedAt: 4n,
        finishedAt: 5n,
        error: "agent exploded",
        output: null,
        payload: null,
        iteration: 1,
      },
    ],
  };

  it("groups region states by (nodeId, iteration) and keeps the latest round as the node state", () => {
    const display = buildDisplayRun(detail, ITERATION_GRAPH);
    expect(display.nodeStates.fix).toMatchObject({
      status: "failed",
      iteration: 1,
      errorMessage: "agent exploded",
    });
    expect(display.roundStates?.fix).toHaveLength(2);
    expect(display.roundStates?.fix[0]).toMatchObject({
      nodeRunId: "fix-attempt-0",
      status: "succeeded",
      iteration: 0,
      output: { summary: "fixed round 0" },
    });
    expect(display.roundStates?.fix[1]).toMatchObject({
      nodeRunId: "fix-attempt-1",
      status: "failed",
      iteration: 1,
    });
    // The iteration node itself carries its own outer state.
    expect(display.nodeStates.iter).toMatchObject({ status: "running" });
  });

  it("keeps outer single-round nodes out of roundStates", () => {
    const display = buildDisplayRun(detail, ITERATION_GRAPH);
    expect(display.roundStates?.start).toBeUndefined();
    expect(display.roundStates?.iter).toBeUndefined();
  });

  it("projects the server's current root and bound item before any member is dispatched", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        rootScopeId: "after-restart",
        nodes: detail.nodes.filter((node) => node.nodeId !== "fix"),
        variables: [{ selector: ["iter", "index"], value: 0 }],
      },
      ITERATION_GRAPH,
    );
    expect(display.rootScopeId).toBe("after-restart");
    expect(display.nodeStates.iter.boundItemIndex).toBe(0);
    expect(display.roundStates?.fix).toBeUndefined();
  });

  it("projects totalItems on an iteration node from direct and nested iterator selectors", () => {
    const direct = buildDisplayRun(
      {
        ...detail,
        variables: [
          { selector: ["start", "prs"], value: ["a", "b", "c", "d", "e"] },
          { selector: ["iter", "index"], value: 0 },
        ],
      },
      ITERATION_GRAPH,
    );
    expect(direct.nodeStates.iter.totalItems).toBe(5);

    const nestedGraph = ITERATION_GRAPH.replace(
      '"iteratorSelector":["start","prs"]',
      '"iteratorSelector":["start","payload","items"]',
    );
    const nested = buildDisplayRun(
      {
        ...detail,
        variables: [
          { selector: ["start", "payload"], value: { items: ["x", "y", "z"] } },
        ],
      },
      nestedGraph,
    );
    expect(nested.nodeStates.iter.totalItems).toBe(3);

    const missing = buildDisplayRun(
      { ...detail, variables: [] },
      ITERATION_GRAPH,
    );
    expect(missing.nodeStates.iter.totalItems).toBeUndefined();

    // Non-array targets must not populate totalItems.
    const nonArray = buildDisplayRun(
      {
        ...detail,
        variables: [{ selector: ["start", "prs"], value: "not-an-array" }],
      },
      ITERATION_GRAPH,
    );
    expect(nonArray.nodeStates.iter.totalItems).toBeUndefined();

    // Nested selector traversing an array or inherited prototype property must return undefined.
    const arraySegmentGraph = ITERATION_GRAPH.replace(
      '"iteratorSelector":["start","prs"]',
      '"iteratorSelector":["start","payload","0"]',
    );
    const arraySegment = buildDisplayRun(
      {
        ...detail,
        variables: [{ selector: ["start", "payload"], value: [["a", "b"]] }],
      },
      arraySegmentGraph,
    );
    expect(arraySegment.nodeStates.iter.totalItems).toBeUndefined();

    const inheritedPayload = Object.create({ items: ["x", "y"] }) as Record<
      string,
      unknown
    >;
    const inheritedSegment = buildDisplayRun(
      {
        ...detail,
        variables: [
          { selector: ["start", "payload"], value: inheritedPayload },
        ],
      },
      nestedGraph,
    );
    expect(inheritedSegment.nodeStates.iter.totalItems).toBeUndefined();
  });

  it("prefers backend iterationTotalItems from the revised graph over the frozen snapshot selector", () => {
    const revised = buildDisplayRun(
      {
        ...detail,
        variables: [
          { selector: ["start", "prs"], value: ["a", "b", "c", "d", "e"] },
          { selector: ["start", "short"], value: ["e", "c"] },
        ],
        iterationTotalItems: { iter: 2 },
      },
      ITERATION_GRAPH,
    );
    expect(revised.nodeStates.iter.totalItems).toBe(2);

    // Older hosts that omit the field keep the frozen snapshot selector fallback.
    const legacy = buildDisplayRun(
      {
        ...detail,
        variables: [
          { selector: ["start", "prs"], value: ["a", "b", "c", "d", "e"] },
        ],
      },
      ITERATION_GRAPH,
    );
    expect(legacy.nodeStates.iter.totalItems).toBe(5);
  });

  it("does not fall back to the frozen snapshot when a newer host omits the container entry", () => {
    const missingEntry = buildDisplayRun(
      {
        ...detail,
        variables: [
          { selector: ["start", "prs"], value: ["a", "b", "c", "d", "e"] },
        ],
        iterationTotalItems: {},
      },
      ITERATION_GRAPH,
    );
    expect(missingEntry.nodeStates.iter.totalItems).toBeUndefined();
  });
});

describe("buildDisplayRun", () => {
  const detail = {
    run: {
      id: "run-1",
      workspaceId: "workspace-t1",
      workflowId: "workflow-a",
      snapshotId: "snap-1",
      name: "审查流程 1",
      status: "pending",
      state: '{"current_nodes":["prompt-1"]}',
      input: null,
      startedAt: null,
      finishedAt: null,
      createdAt: 1n,
      updatedAt: 1n,
    },
    name: "审查流程 1",
    projectId: "p1",
    variables: [],
    conditionDecisions: {},
    nodes: [
      {
        nodeId: "explore",
        status: "running",
        startedAt: 2n,
        finishedAt: null,
        error: null,
        output: null,
        payload: null,
      },
    ],
  };

  it("projects condition decisions from each selected scope without using the global decision", () => {
    const graph = JSON.stringify({
      ...JSON.parse(GRAPH),
      nodes: [
        {
          id: "loop",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "loop", title: "Loop", description: "" },
        },
        {
          id: "decision",
          parentId: "loop",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: {
            kind: "condition",
            title: "Decision",
            description: "",
            containerId: "loop",
          },
        },
      ],
      edges: [],
    });
    const display = buildDisplayRun(
      {
        ...detail,
        conditionDecisions: { decision: "wrong-global" },
        scopes: ["else", "pass", undefined].map((branch, index) => ({
          id: `scope-${index}`,
          parentLoopNodeRunId: "parent",
          roundIndex: index + 1,
          status: "succeeded" as const,
          createdAt: 1n,
          updatedAt: 2n,
          ...(branch ? { conditionDecisions: { decision: branch } } : {}),
        })),
        nodes: [0, 1, 2].map((index) => ({
          id: `node-${index}`,
          scopeId: `scope-${index}`,
          nodeId: "decision",
          status: "succeeded",
          startedAt: null,
          finishedAt: null,
          error: null,
          output: null,
          payload: null,
        })),
      },
      graph,
    );
    expect(display.rounds?.map((round) => round.nodeStates.decision)).toEqual([
      { nodeRunId: "node-0", status: "succeeded", selectedBranchId: "else" },
      { nodeRunId: "node-1", status: "succeeded", selectedBranchId: "pass" },
      { nodeRunId: "node-2", status: "succeeded" },
    ]);
  });

  it("projects a paused pending run to awaiting_input", () => {
    const display = buildDisplayRun(detail, GRAPH);
    expect(display.status).toBe("awaiting_input");
  });

  it("projects a parked turn's completion preview and derives readiness", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: 3n,
            error: null,
            output: null,
            payload: JSON.stringify({
              completion: {
                userSeq: 7,
                turnKey: { userSeq: 7, endedSeq: 8 },
                stopReason: "end_turn",
                blockers: [],
                warnings: ["empty_output"],
                outputDigest: "sha256:abc",
                provisional: false,
              },
            }),
          },
        ],
      },
      GRAPH,
    );

    expect(display.nodeStates.explore).toMatchObject({
      status: "awaiting_input",
      completion: {
        userSeq: 7,
        turnKey: { userSeq: 7, endedSeq: 8 },
        stopReason: "end_turn",
        blockers: [],
        warnings: ["empty_output"],
        outputDigest: "sha256:abc",
        provisional: false,
        ready: true,
      },
    });
  });

  it("projects an accepted agent signal from the payload's completion metadata", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: JSON.stringify({
              completion: {
                userSeq: 7,
                turnKey: { userSeq: 7, endedSeq: 8 },
                stopReason: "end_turn",
                turnOrigin: "workflow",
                parkKind: "awaiting_user",
                blockers: [
                  { kind: "turn_unconfirmed", params: {} },
                  { kind: "agent_confirmation_pending", params: {} },
                ],
                warnings: [],
                provisional: false,
              },
              completionPolicy: "agent",
              agentSignal: {
                signalId: "signal-1",
                requestedAt: 1,
                turnKey: { userSeq: 7, endedSeq: 8 },
              },
              autoAcceptAgentCompletion: true,
            }),
          },
        ],
      },
      GRAPH,
    );

    expect(display.nodeStates.explore.completion).toMatchObject({
      completionPolicy: "agent",
      agentSignal: {
        signalId: "signal-1",
        turnKey: { userSeq: 7, endedSeq: 8 },
      },
      autoAcceptAgentCompletion: true,
      requiresAgentConfirmation: true,
      awaitsAgentSignal: false,
      ready: false,
    });
  });

  it("projects an interactive verdict from the settled completion snapshot", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: JSON.stringify({
              completion: {
                turnKey: { userSeq: 7, endedSeq: 8 },
                stopReason: "end_turn",
                parkKind: "awaiting_user",
                blockers: [{ kind: "task_verdict_failed", params: {} }],
                warnings: [],
                provisional: false,
                taskVerdict: {
                  status: "failed",
                  criteriaSnapshot: "checks pass",
                  reason: "checks failed",
                  unmetCriteria: ["test suite"],
                },
              },
              completionPolicy: "agent",
            }),
          },
        ],
      },
      GRAPH,
    );
    expect(display.nodeStates.explore).toMatchObject({
      status: "task_blocked",
      taskVerdict: {
        status: "failed",
        criteria: "checks pass",
        reason: "checks failed",
        unmetCriteria: ["test suite"],
        candidateValid: true,
      },
      completion: {
        ready: false,
        blockers: [{ kind: "task_verdict_failed", params: {} }],
      },
    });
  });
  it("does not offer an agent confirmation for an abnormal park with a signal", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: JSON.stringify({
              completion: {
                userSeq: 7,
                turnKey: { userSeq: 7, endedSeq: 8 },
                stopReason: "cancelled",
                turnOrigin: "human",
                stopCause: "prompt_timed_out",
                parkKind: "abnormal",
                blockers: [{ kind: "turn_stopped", params: {} }],
                warnings: [],
                provisional: false,
              },
              completionPolicy: "agent",
              agentSignal: {
                signalId: "signal-stale",
                requestedAt: 1,
                turnKey: { userSeq: 7, endedSeq: 8 },
              },
              autoAcceptAgentCompletion: true,
            }),
          },
        ],
      },
      GRAPH,
    );

    expect(display.nodeStates.explore.completion).toMatchObject({
      parkKind: "abnormal",
      requiresAgentConfirmation: false,
      awaitsAgentSignal: false,
      ready: false,
    });
  });

  it("keeps blockers blocking and normalizes an unknown future blocker", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: JSON.stringify({
              completion: {
                userSeq: 7,
                blockers: [
                  { kind: "structured_invalid", params: { message: "bad" } },
                  { kind: "a_future_blocker", params: null },
                ],
                warnings: [],
                provisional: true,
              },
            }),
          },
        ],
      },
      GRAPH,
    );

    expect(display.nodeStates.explore.completion).toMatchObject({
      blockers: [
        { kind: "structured_invalid", params: { message: "bad" } },
        { kind: "turn_unknown", params: {} },
      ],
      provisional: true,
      ready: false,
    });
  });

  it("projects the park classification and stop cause of a parked turn", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: JSON.stringify({
              completion: {
                userSeq: 7,
                turnKey: { userSeq: 7, endedSeq: 8 },
                stopReason: "cancelled",
                turnOrigin: "human",
                stopCause: "user_stopped",
                parkKind: "awaiting_user",
                blockers: [{ kind: "turn_stopped", params: {} }],
                warnings: [],
                provisional: false,
              },
            }),
          },
        ],
      },
      GRAPH,
    );

    expect(display.nodeStates.explore.completion).toMatchObject({
      turnOrigin: "human",
      stopCause: "user_stopped",
      parkKind: "awaiting_user",
      needsConfirmation: false,
      ready: false,
    });
  });

  it("keeps the unconfirmed opening turn awaiting confirmation on both sides", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: JSON.stringify({
              completion: {
                userSeq: 7,
                turnKey: { userSeq: 7, endedSeq: 8 },
                stopReason: "end_turn",
                turnOrigin: "workflow",
                stopCause: null,
                parkKind: "awaiting_user",
                blockers: [{ kind: "turn_unconfirmed", params: {} }],
                warnings: [],
                provisional: false,
              },
            }),
          },
        ],
      },
      GRAPH,
    );

    expect(display.nodeStates.explore.completion).toMatchObject({
      turnOrigin: "workflow",
      stopCause: null,
      parkKind: "awaiting_user",
      needsConfirmation: true,
      ready: false,
    });
  });

  it("does not ask for confirmation on a provisional or multi-blocker snapshot", () => {
    const provisional = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: JSON.stringify({
              completion: {
                userSeq: 7,
                blockers: [{ kind: "turn_unconfirmed", params: {} }],
                warnings: [],
                provisional: true,
              },
            }),
          },
        ],
      },
      GRAPH,
    );
    expect(provisional.nodeStates.explore.completion).toMatchObject({
      provisional: true,
      needsConfirmation: false,
    });

    const mixed = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: JSON.stringify({
              completion: {
                userSeq: 7,
                blockers: [
                  { kind: "turn_unconfirmed", params: {} },
                  { kind: "output_missing", params: {} },
                ],
                warnings: [],
                provisional: false,
              },
            }),
          },
        ],
      },
      GRAPH,
    );
    expect(mixed.nodeStates.explore.completion).toMatchObject({
      needsConfirmation: false,
    });
  });

  it("keeps old snapshots and unknown enum values on the legacy projection", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: JSON.stringify({
              completion: {
                userSeq: 7,
                turnOrigin: "robot",
                stopCause: "exploded",
                parkKind: "future_park",
                blockers: [{ kind: "turn_stopped", params: {} }],
                warnings: [],
                provisional: false,
              },
            }),
          },
        ],
      },
      GRAPH,
    );

    const completion = display.nodeStates.explore.completion;
    expect(completion).toBeDefined();
    expect(completion).not.toHaveProperty("turnOrigin");
    expect(completion).not.toHaveProperty("stopCause");
    expect(completion).not.toHaveProperty("parkKind");
    expect(completion).toMatchObject({
      needsConfirmation: false,
      ready: false,
    });
  });

  it("leaves completion absent on older node runs without a snapshot", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: null,
          },
        ],
      },
      GRAPH,
    );

    expect(display.nodeStates.explore).not.toHaveProperty("completion");
  });

  it("preserves the committed workflow output separately from node outputs", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        run: {
          ...detail.run,
          status: "succeeded",
          output: '{"result":"done"}',
        },
      },
      GRAPH,
    );
    expect(display.finalOutput).toBe('{"result":"done"}');
  });

  it("carries the run-task's real project id onto the display run", () => {
    const display = buildDisplayRun(detail, GRAPH);
    expect(display.projectId).toBe("p1");
  });

  it("builds the definition snapshot and per-node states from the frozen graph", () => {
    const display = buildDisplayRun(detail, GRAPH);
    expect(display.definitionSnapshot.name).toBe("审查流程 1");
    expect(display.definitionSnapshot.description).toBe("审查流程");
    expect(display.nodeStates.start).toEqual({ status: "idle" });
    expect(display.nodeStates.explore.status).toBe("running");
    expect(display.nodeStates.explore.startedAt).toBe(
      new Date(2).toISOString(),
    );
  });

  it("projects node session ids for future stage-scoped Diff", () => {
    const withSession = {
      ...detail,
      nodes: [
        {
          nodeId: "explore",
          status: "running",
          startedAt: 2n,
          finishedAt: null,
          error: null,
          output: null,
          payload: null,
          sessionId: "session-explore",
        },
      ],
    };
    const display = buildDisplayRun(withSession, GRAPH);
    expect(display.nodeStates.explore.sessionId).toBe("session-explore");
  });

  it.each(["root:run-1", "root:restarted-execution"])(
    "projects root nodes in %s while isolating Loop rounds",
    (rootScopeId) => {
      const loopGraph = JSON.stringify({
        nodes: [
          ...JSON.parse(GRAPH).nodes,
          {
            id: "output",
            type: "workflow",
            position: { x: 1000, y: 0 },
            data: { kind: "output", title: "Result", description: "" },
          },
          {
            id: "loop-1",
            type: "workflow",
            position: { x: 400, y: 0 },
            data: { kind: "loop", title: "循环", description: "" },
          },
          {
            id: "child-agent",
            type: "workflow",
            parentId: "loop-1",
            position: { x: 80, y: 100 },
            data: {
              kind: "agent",
              title: "改进",
              description: "",
              containerId: "loop-1",
            },
          },
        ],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 1 },
      });
      const display = buildDisplayRun(
        {
          ...detail,
          run: { ...detail.run, status: "succeeded", state: null },
          scopes: [
            {
              id: "scope-1",
              parentLoopNodeRunId: "node-run-loop",
              roundIndex: 0,
              status: "succeeded" as const,
              createdAt: 10n,
              updatedAt: 20n,
            },
            {
              id: "scope-2",
              parentLoopNodeRunId: "node-run-loop",
              roundIndex: 1,
              status: "succeeded" as const,
              createdAt: 30n,
              updatedAt: 40n,
            },
          ],
          nodes: [
            ...["start", "output"].map((nodeId) => ({
              id: `node-run-${nodeId}`,
              scopeId: rootScopeId,
              nodeId,
              status: "succeeded",
              startedAt: null,
              finishedAt: null,
              error: null,
              output: null,
              payload: null,
            })),
            {
              id: "node-run-loop",
              scopeId: rootScopeId,
              nodeId: "loop-1",
              status: "succeeded",
              startedAt: 1n,
              finishedAt: 50n,
              error: null,
              output: null,
              payload: null,
            },
            {
              id: "node-run-child-1",
              scopeId: "scope-1",
              nodeId: "child-agent",
              status: "succeeded",
              startedAt: 11n,
              finishedAt: 19n,
              error: null,
              output: '"first"',
              payload: null,
            },
            {
              id: "node-run-child-2",
              scopeId: "scope-2",
              nodeId: "child-agent",
              status: "succeeded",
              startedAt: 31n,
              finishedAt: 39n,
              error: null,
              output: '"second"',
              payload: null,
            },
          ],
        },
        loopGraph,
      );

      expect(display.status).toBe("succeeded");
      expect(display.nodeStates).toEqual({
        start: { nodeRunId: "node-run-start", status: "succeeded" },
        explore: { status: "idle" },
        output: { nodeRunId: "node-run-output", status: "succeeded" },
        "loop-1": {
          nodeRunId: "node-run-loop",
          status: "succeeded",
          startedAt: new Date(1).toISOString(),
          finishedAt: new Date(50).toISOString(),
        },
        "child-agent": { status: "idle" },
      });
      expect(display.rounds).toEqual([
        expect.objectContaining({
          id: "scope-1",
          parentLoopNodeId: "loop-1",
          roundIndex: 0,
          nodeStates: {
            "child-agent": expect.objectContaining({ status: "succeeded" }),
          },
        }),
        expect.objectContaining({
          id: "scope-2",
          parentLoopNodeId: "loop-1",
          roundIndex: 1,
          nodeStates: {
            "child-agent": expect.objectContaining({ status: "succeeded" }),
          },
        }),
      ]);
    },
  );

  it("surfaces the committed run input on the start node as kickoff input", () => {
    const display = buildDisplayRun(
      {
        ...detail,
        run: { ...detail.run, input: "只审查 README" },
      },
      GRAPH,
    );
    expect(display.kickoffInput).toBe("只审查 README");
    const startNode = display.definitionSnapshot.nodes.find(
      (node) => node.id === "start",
    );
    expect(startNode?.data.input).toBe("只审查 README");
  });

  it("projects assigned and unassigned typed variables onto the Start node", () => {
    const graph = JSON.stringify({
      ...JSON.parse(GRAPH),
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: {
            kind: "start",
            title: "开始",
            description: "",
            inputVariables: [
              { name: "count", valueType: "integer", value: 1 },
              { name: "tags", valueType: "array", value: ["draft"] },
            ],
          },
        },
        JSON.parse(GRAPH).nodes[1],
      ],
    });
    const display = buildDisplayRun(
      {
        ...detail,
        variables: [
          { selector: ["start", "count"], value: 3 },
          { selector: ["start", "tags"] },
        ],
      },
      graph,
    );
    const startNode = display.definitionSnapshot.nodes.find(
      (node) => node.id === "start",
    );

    expect(startNode?.data.inputVariables).toEqual([
      { name: "count", valueType: "integer", value: 3 },
      { name: "tags", valueType: "array", value: undefined },
    ]);
  });

  it("projects node file changes from the run payload", () => {
    const withFiles = {
      ...detail,
      nodes: [
        {
          nodeId: "explore",
          status: "succeeded",
          startedAt: 10n,
          finishedAt: 30n,
          error: null,
          output: null,
          payload:
            '{"file_changes":[null,{"path":"src/a.ts","additions":1,"deletions":0},{"path":"src/new.ts","additions":1,"deletions":0}]}',
        },
      ],
    };
    const display = buildDisplayRun(withFiles, GRAPH);
    const missing = buildDisplayRun(
      {
        ...withFiles,
        nodes: withFiles.nodes.map((node) => ({
          ...node,
          payload: '{"file_changes_status":"unavailable","file_changes":[]}',
        })),
      },
      GRAPH,
    );
    expect(missing.nodeStates.explore.fileChangesStatus).toBe("unavailable");
    expect(display.nodeStates.explore.fileChanges).toEqual([
      { path: "src/a.ts", additions: 1, deletions: 0 },
      { path: "src/new.ts", additions: 1, deletions: 0 },
    ]);
  });

  it("projects camelCase errorDetail from payload.error_detail", () => {
    const withError = {
      ...detail,
      nodes: [
        {
          nodeId: "explore",
          status: "failed",
          startedAt: 10n,
          finishedAt: 30n,
          error: "review failed",
          output: null,
          payload:
            '{"error_detail":{"kind":"structured_output","message":"review failed","source_chain":["not json"],"attempt":2,"resumable":false,"injects_previous_failure":true,"recorded_at":50}}',
        },
      ],
    };
    const display = buildDisplayRun(withError, GRAPH);
    expect(display.nodeStates.explore.errorDetail).toEqual({
      kind: "structured_output",
      message: "review failed",
      sourceChain: ["not json"],
      attempt: 2,
      resumable: false,
      injectsPreviousFailure: true,
      recordedAt: 50,
    });
  });

  // Rows written before the backend recorded the flag must not read as "injection switched off".
  it("leaves injectsPreviousFailure absent when the payload key is absent", () => {
    const withError = {
      ...detail,
      nodes: [
        {
          nodeId: "explore",
          status: "failed",
          startedAt: 10n,
          finishedAt: 30n,
          error: "review failed",
          output: null,
          payload:
            '{"error_detail":{"kind":"structured_output","message":"review failed","source_chain":["not json"],"attempt":2,"resumable":false,"recorded_at":50}}',
        },
      ],
    };
    const display = buildDisplayRun(withError, GRAPH);
    expect(display.nodeStates.explore.errorDetail).toBeDefined();
    expect(
      display.nodeStates.explore.errorDetail?.injectsPreviousFailure,
    ).toBeUndefined();
  });

  it.each([
    { recorded: "true", expected: true },
    { recorded: "false", expected: false },
  ])(
    "projects autoRetryable $expected when the row recorded it",
    ({ recorded, expected }) => {
      const withError = {
        ...detail,
        nodes: [
          {
            nodeId: "explore",
            status: "failed",
            startedAt: 10n,
            finishedAt: 30n,
            error: "bad prompt",
            output: null,
            payload: `{"error_detail":{"kind":"prompt_template","message":"bad prompt","source_chain":[],"attempt":1,"resumable":false,"injects_previous_failure":false,"auto_retryable":${recorded},"recorded_at":50}}`,
          },
        ],
      };
      const display = buildDisplayRun(withError, GRAPH);
      expect(display.nodeStates.explore.errorDetail?.autoRetryable).toBe(
        expected,
      );
    },
  );

  it("leaves autoRetryable absent on rows written before the backend recorded it", () => {
    const withError = {
      ...detail,
      nodes: [
        {
          nodeId: "explore",
          status: "failed",
          startedAt: 10n,
          finishedAt: 30n,
          error: "bad prompt",
          output: null,
          payload:
            '{"error_detail":{"kind":"prompt_template","message":"bad prompt","source_chain":[],"attempt":1,"resumable":false,"injects_previous_failure":false,"recorded_at":50}}',
        },
      ],
    };
    const display = buildDisplayRun(withError, GRAPH);
    expect(display.nodeStates.explore.errorDetail).not.toHaveProperty(
      "autoRetryable",
    );
  });

  it("projects injectedFailureContext from payload.injected_failure_context", () => {
    const withInjected = {
      ...detail,
      nodes: [
        {
          nodeId: "explore",
          status: "running",
          startedAt: 10n,
          finishedAt: null,
          error: null,
          output: null,
          payload:
            '{"injected_failure_context":"## 上一次尝试（第 1 次）失败信息"}',
        },
      ],
    };
    const display = buildDisplayRun(withInjected, GRAPH);
    expect(display.nodeStates.explore.injectedFailureContext).toBe(
      "## 上一次尝试（第 1 次）失败信息",
    );
  });

  it("projects the node conversation from its run output", () => {
    const withConversation = {
      ...detail,
      nodes: [
        {
          nodeId: "explore",
          status: "succeeded",
          startedAt: 10n,
          finishedAt: 30n,
          error: null,
          output:
            '[{"role":"user","text":"帮我审查"},{"role":"assistant","text":"好的，开始"}]',
          payload: null,
        },
      ],
    };
    const display = buildDisplayRun(withConversation, GRAPH);
    expect(display.nodeStates.explore.conversation).toEqual([
      {
        kind: "message",
        id: "node-output-0",
        runId: "run-1",
        nodeId: "explore",
        sessionId: "",
        role: "user",
        markdown: "帮我审查",
        status: "complete",
        createdAt: new Date(10).toISOString(),
        updatedAt: new Date(10).toISOString(),
      },
      {
        kind: "message",
        id: "node-output-1",
        runId: "run-1",
        nodeId: "explore",
        sessionId: "",
        role: "assistant",
        markdown: "好的，开始",
        status: "complete",
        createdAt: new Date(1010).toISOString(),
        updatedAt: new Date(1010).toISOString(),
      },
    ]);
  });

  it("keeps Output JSON as output instead of projecting an Agent conversation", () => {
    const outputGraph = JSON.stringify({
      nodes: [
        ...JSON.parse(GRAPH).nodes,
        {
          id: "output-1",
          type: "workflow",
          position: { x: 400, y: 0 },
          data: { kind: "output", title: "输出", description: "" },
        },
      ],
      edges: [],
      viewport: { x: 0, y: 0, zoom: 1 },
    });
    const output = '[{"role":"assistant","text":"这也是合法的业务结果"}]';
    const display = buildDisplayRun(
      {
        ...detail,
        nodes: [
          {
            nodeId: "output-1",
            status: "succeeded",
            startedAt: 10n,
            finishedAt: 20n,
            error: null,
            output,
            payload: null,
          },
        ],
      },
      outputGraph,
    );

    expect(display.nodeStates["output-1"]).toEqual({
      status: "succeeded",
      startedAt: new Date(10).toISOString(),
      finishedAt: new Date(20).toISOString(),
      output: { summary: output },
    });
  });

  it("derives awaiting_input node state from a pending node-run", () => {
    const pendingDetail = {
      ...detail,
      nodes: [
        {
          nodeId: "explore",
          status: "pending",
          startedAt: null,
          finishedAt: null,
          error: null,
          output: null,
          payload: null,
        },
      ],
    };
    const display = buildDisplayRun(pendingDetail, GRAPH);
    expect(display.nodeStates.explore.status).toBe("awaiting_input");
  });

  it("marks nodes behind a lost condition branch inactive from the run variable pool", () => {
    const branching = JSON.stringify({
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "start", title: "", description: "" },
        },
        {
          id: "c",
          type: "workflow",
          position: { x: 100, y: 0 },
          data: { kind: "condition", title: "", description: "" },
        },
        {
          id: "ok",
          type: "workflow",
          position: { x: 200, y: 0 },
          data: { kind: "agent", title: "", description: "" },
        },
        {
          id: "no",
          type: "workflow",
          position: { x: 200, y: 100 },
          data: { kind: "agent", title: "", description: "" },
        },
      ],
      edges: [
        { id: "e1", source: "start", target: "c" },
        { id: "e2", source: "c", sourceHandle: "approved", target: "ok" },
        { id: "e3", source: "c", sourceHandle: "else", target: "no" },
      ],
      viewport: { x: 0, y: 0, zoom: 1 },
    });
    const branchingDetail = {
      ...detail,
      run: {
        ...detail.run,
        status: "succeeded",
      },
      conditionDecisions: { c: "approved" },
      nodes: [
        {
          nodeId: "start",
          status: "succeeded",
          startedAt: 1n,
          finishedAt: 2n,
          error: null,
          output: null,
          payload: null,
        },
        {
          nodeId: "c",
          status: "succeeded",
          startedAt: 1n,
          finishedAt: 2n,
          error: null,
          output: null,
          payload: null,
        },
      ],
    };
    const display = buildDisplayRun(branchingDetail, branching);
    expect(display.nodeStates.ok.status).toBe("idle");
    expect(display.nodeStates.no.status).toBe("inactive");
  });
});

describe("buildDisplayRun runtime deliverable checklist projection", () => {
  const declaredItems = [
    { path: "reports/final.md", mustChange: true, description: "Final report" },
    { path: "reports/appendix.md" },
  ];
  const current = {
    revision: 2,
    declarationId: "decl-1",
    attemptId: "attempt-1",
    turnKey: { userSeq: 3, endedSeq: 4 },
    declaredAt: 1730000000000,
    digest: "sha256:current",
    items: declaredItems,
  };

  /** Builds one parked agent row carrying a runtime checklist payload. */
  function runWithChecklist(deliverableChecklist: unknown) {
    return buildDisplayRun(
      {
        run: {
          id: "run-1",
          workflowId: "workflow-a",
          snapshotId: "snap-1",
          status: "running",
          state: '{"current_nodes":["explore"]}',
          input: null,
          startedAt: 1n,
          finishedAt: null,
          createdAt: 1n,
          updatedAt: 2n,
        },
        name: "清单流程",
        projectId: "p1",
        variables: [],
        conditionDecisions: {},
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: JSON.stringify({
              completion: {
                userSeq: 3,
                turnKey: { userSeq: 3, endedSeq: 4 },
                stopReason: "end_turn",
                parkKind: "awaiting_user",
                blockers: [{ kind: "agent_signal_pending", params: {} }],
                warnings: [],
                provisional: false,
              },
              completionPolicy: "agent",
              deliverableChecklist,
            }),
          },
        ],
      },
      GRAPH,
    );
  }

  it("leaves the checklist absent when the payload carries no key", () => {
    const display = buildDisplayRun(
      {
        run: {
          id: "run-1",
          workflowId: "workflow-a",
          snapshotId: "snap-1",
          status: "running",
          state: '{"current_nodes":["explore"]}',
          input: null,
          startedAt: 1n,
          finishedAt: null,
          createdAt: 1n,
          updatedAt: 2n,
        },
        name: "旧流程",
        projectId: "p1",
        variables: [],
        conditionDecisions: {},
        nodes: [
          {
            nodeId: "explore",
            status: "pending",
            startedAt: 2n,
            finishedAt: null,
            error: null,
            output: null,
            payload: JSON.stringify({ completionPolicy: "agent" }),
          },
        ],
      },
      GRAPH,
    );
    expect(display.nodeStates.explore).not.toHaveProperty("checklist");
  });

  it("projects a confirmed revision with its observation and leaves completion.ready unchanged", () => {
    const display = runWithChecklist({
      current,
      confirmation: {
        revision: 2,
        digest: "sha256:current",
        by: "human",
        at: 1730000005000,
        items: declaredItems,
      },
      observation: {
        revision: 2,
        turnKey: { userSeq: 3, endedSeq: 4 },
        undecidablePaths: ["reports/final.md"],
      },
    });
    expect(display.nodeStates.explore.checklist).toEqual({
      status: "confirmed",
      current,
      confirmation: {
        revision: 2,
        digest: "sha256:current",
        by: "human",
        at: 1730000005000,
        items: declaredItems,
      },
      observation: {
        revision: 2,
        turnKey: { userSeq: 3, endedSeq: 4 },
        undecidablePaths: ["reports/final.md"],
      },
      diff: { added: [], removed: [], changed: [], unchanged: true },
    });
    // The checklist gate never changes the existing completion snapshot semantics.
    expect(display.nodeStates.explore.completion).toMatchObject({
      ready: false,
      awaitsAgentSignal: true,
    });
  });

  it("keeps a valid current unconfirmed and diffs a stale confirmation against it", () => {
    const display = runWithChecklist({
      current,
      confirmation: {
        revision: 1,
        digest: "sha256:previous",
        by: "human",
        at: 1730000005000,
        items: [
          {
            path: "reports/final.md",
            mustChange: false,
            description: "Final report",
          },
          { path: "reports/old.md", mustChange: true },
        ],
      },
    });
    expect(display.nodeStates.explore.checklist).toMatchObject({
      status: "unconfirmed",
      current,
      confirmation: { revision: 1, digest: "sha256:previous" },
      diff: {
        added: [{ path: "reports/appendix.md" }],
        removed: [{ path: "reports/old.md", mustChange: true }],
        changed: [
          {
            path: "reports/final.md",
            fields: ["mustChange"],
            previous: {
              path: "reports/final.md",
              mustChange: false,
              description: "Final report",
            },
            current: {
              path: "reports/final.md",
              mustChange: true,
              description: "Final report",
            },
          },
        ],
        unchanged: false,
      },
    });
  });

  it("treats an absent current or a non-object payload as missing", () => {
    expect(runWithChecklist({}).nodeStates.explore.checklist).toEqual({
      status: "missing",
    });
    expect(
      runWithChecklist({ current: null }).nodeStates.explore.checklist,
    ).toEqual({ status: "missing" });
    expect(runWithChecklist("corrupt").nodeStates.explore.checklist).toEqual({
      status: "missing",
    });
  });

  it.each([
    ["missing digest", { ...current, digest: "" }],
    ["empty items", { ...current, items: [] }],
    [
      "duplicate paths",
      { ...current, items: [declaredItems[0], declaredItems[0]] },
    ],
    ["malformed item", { ...current, items: [{ path: "" }] }],
    ["non-integer revision", { ...current, revision: 1.5 }],
    ["missing turn key", { ...current, turnKey: null }],
  ])("treats a current with %s as invalid", (_name, invalidCurrent) => {
    expect(
      runWithChecklist({ current: invalidCurrent }).nodeStates.explore
        .checklist,
    ).toEqual({ status: "invalid" });
  });

  it.each([
    ["missing", undefined],
    [
      "non-human confirmation",
      {
        revision: 2,
        digest: "sha256:current",
        by: "auto",
        at: 1,
        items: declaredItems,
      },
    ],
    [
      "missing items snapshot",
      { revision: 2, digest: "sha256:current", by: "human", at: 1 },
    ],
    [
      "too many items",
      {
        revision: 2,
        digest: "sha256:current",
        by: "human",
        at: 1,
        items: Array.from({ length: 33 }, (_, index) => ({
          path: `f-${index}.md`,
        })),
      },
    ],
  ])(
    "keeps a valid current unconfirmed for a %s confirmation",
    (_name, confirmation) => {
      const checklist = runWithChecklist({ current, confirmation }).nodeStates
        .explore.checklist;
      expect(checklist?.status).toBe("unconfirmed");
      expect(checklist?.confirmation).toBeUndefined();
    },
  );

  it("refuses to confirm when the snapshot items differ from the current items", () => {
    const checklist = runWithChecklist({
      current,
      confirmation: {
        revision: 2,
        digest: "sha256:current",
        by: "human",
        at: 1,
        items: [{ path: "reports/final.md", mustChange: true }],
      },
    }).nodeStates.explore.checklist;
    expect(checklist).toMatchObject({ status: "unconfirmed" });
    expect(checklist?.diff?.unchanged).toBe(false);
    expect(checklist?.diff?.added).toEqual([{ path: "reports/appendix.md" }]);
  });

  it("drops a malformed observation without hiding the valid checklist", () => {
    const checklist = runWithChecklist({
      current,
      observation: { revision: 2, turnKey: null, undecidablePaths: "nope" },
    }).nodeStates.explore.checklist;
    expect(checklist?.status).toBe("unconfirmed");
    expect(checklist?.observation).toBeUndefined();
    expect(checklist?.current?.items).toEqual(declaredItems);
  });
});

describe("useRealWorkflowRun", () => {
  it("returns the display run together with its workspace id", async () => {
    const state = seededState();
    state.projects = [{ id: "p1", name: "Demo" }];
    state.workflows = [
      {
        workflow: {
          id: "workflow-a",
          namespace: "local",
          name: "审查流程",
          publishedSnapshotId: "snap-1",
          createdAt: 1n,
          updatedAt: 1n,
        },
        draft: {
          id: "draft-1",
          workflowId: "workflow-a",
          version: "draft",
          graph: GRAPH,
          createdAt: 1n,
          updatedAt: 1n,
        },
        published: [
          {
            id: "snap-1",
            workflowId: "workflow-a",
            version: "v1",
            graph: GRAPH,
            createdAt: 1n,
            updatedAt: null,
          },
        ],
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const { result } = renderHookWithClient(
      () => useRealWorkflowRun("run-1"),
      client,
    );
    await waitFor(() => expect(result.current.data).toBeDefined());
    expect(result.current.data?.workspaceId).toBe("workspace-t1");
    expect(result.current.data?.run.id).toBe("run-1");
    expect(result.current.data?.run.name).toBe("审查流程 1");
  });

  it("copies Theater display status onto the sidebar list cache", async () => {
    const state = seededState();
    state.workflowRuns[0]!.status = "awaitingInput";
    state.projects = [{ id: "p1", name: "Demo" }];
    state.workflows = [
      {
        workflow: {
          id: "workflow-a",
          namespace: "local",
          name: "审查流程",
          publishedSnapshotId: "snap-1",
          createdAt: 1n,
          updatedAt: 1n,
        },
        draft: {
          id: "draft-1",
          workflowId: "workflow-a",
          version: "draft",
          graph: GRAPH,
          createdAt: 1n,
          updatedAt: 1n,
        },
        published: [
          {
            id: "snap-1",
            workflowId: "workflow-a",
            version: "v1",
            graph: GRAPH,
            createdAt: 1n,
            updatedAt: null,
          },
        ],
      },
    ];
    const client = createTestClient(createFixtureHandlers(state));
    const queryClient = createTestQueryClient();
    queryClient.setQueryData(workflowRunKeys.byProject("p1"), [
      {
        id: "run-1",
        name: "审查流程 1",
        workspaceId: "workspace-t1",
        projectId: "p1",
        workflowId: "workflow-a",
        workflowDeleted: false,
        version: "v1",
        status: "succeeded" as const,
        startedAt: null,
        finishedAt: null,
        createdAt: 1n,
      },
    ]);
    const { result } = renderHookWithClient(
      () => useRealWorkflowRun("run-1"),
      client,
      queryClient,
    );
    await waitFor(() => expect(result.current.data).toBeDefined());
    expect(result.current.data?.run.status).toBe("awaiting_input");
    expect(queryClient.getQueryData(workflowRunKeys.byProject("p1"))).toEqual([
      {
        id: "run-1",
        name: "审查流程 1",
        workspaceId: "workspace-t1",
        projectId: "p1",
        workflowId: "workflow-a",
        workflowDeleted: false,
        version: "v1",
        status: "awaitingInput",
        startedAt: null,
        finishedAt: null,
        createdAt: 1n,
      },
    ]);
  });
});

describe("persisted run hooks", () => {
  it("lists the persisted runs of a project", async () => {
    const state = seededState();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const { result } = renderHookWithClient(
      () => useWorkflowRunsByProject("p1"),
      client,
    );
    await waitFor(() => expect(result.current.data).toBeDefined());
    expect(result.current.data).toEqual([
      {
        id: "run-1",
        name: "审查流程 1",
        workspaceId: "workspace-t1",
        projectId: "p1",
        workflowId: "workflow-a",
        workflowDeleted: false,
        version: "v1",
        status: "pending",
        startedAt: null,
        finishedAt: null,
        createdAt: 1n,
      },
    ]);
  });

  it("renames a run through its workspace-owned name", async () => {
    const state = seededState();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const { result } = renderHookWithClient(
      () => useRenameWorkflowRun(),
      client,
    );
    await result.current.mutateAsync({ runId: "run-1", name: "审查流程 v2" });
    expect(state.workflowRuns[0]?.name).toBe("审查流程 v2");
  });

  it("deletes a run and refreshes its project list", async () => {
    const state = seededState();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    const { result } = renderHookWithClient(
      () => useDeleteWorkflowRun(),
      client,
    );
    await result.current.mutateAsync({ runId: "run-1", projectId: "p1" });
    expect(state.workflowRuns).toEqual([]);
  });

  it("retires the selection when the deleted run is the one open in the workspace", async () => {
    const state = seededState();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    useWorkspaceSelectionStore.getState().selectWorkflowRun("run-1", "p1");
    const { result } = renderHookWithClient(
      () => useDeleteWorkflowRun(),
      client,
    );
    await result.current.mutateAsync({ runId: "run-1", projectId: "p1" });
    expect(useWorkspaceSelectionStore.getState().selection).toEqual({
      projectId: "p1",
      taskId: null,
      sessionId: null,
      workflowRunId: null,
      draftId: null,
    });
  });

  it("keeps the selection when a different run is deleted", async () => {
    const state = seededState();
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    useWorkspaceSelectionStore.getState().selectWorkflowRun("run-other", "p1");
    const { result } = renderHookWithClient(
      () => useDeleteWorkflowRun(),
      client,
    );
    await result.current.mutateAsync({ runId: "run-1", projectId: "p1" });
    expect(useWorkspaceSelectionStore.getState().selection.workflowRunId).toBe(
      "run-other",
    );
  });
});

it("keeps persisted and memory-runtime run identities and list prefixes separate", async () => {
  const client = new QueryClient();
  const persisted = workflowRunKeys.detail("run-1");
  const memory = mockWorkflowKeys.workflowRun("run-1");
  expect(persisted).toEqual(["workflowRun", "detail", "run-1"]);
  expect(memory).toEqual(["workflowRun", "run-1"]);
  client.setQueryData(persisted, { source: "persisted" });
  client.setQueryData(memory, { source: "memory" });
  client.setQueryData(workflowRunKeys.byProject("p1"), []);
  client.setQueryData(mockWorkflowKeys.workflowRuns("p1"), []);
  await client.invalidateQueries({ queryKey: workflowRunKeys.projectLists });
  expect(
    [
      persisted,
      memory,
      workflowRunKeys.byProject("p1"),
      mockWorkflowKeys.workflowRuns("p1"),
    ].map((key) => client.getQueryState(key)?.isInvalidated),
  ).toEqual([false, false, true, false]);
  client.removeQueries({ queryKey: persisted });
  expect(client.getQueryData(memory)).toEqual({ source: "memory" });
  client.clear();
});

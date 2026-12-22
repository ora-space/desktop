import {
  PREVIEW_WITH_SCRIPTS,
  scriptConfirmationRequired,
} from "./fixtures/script-confirmation";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import refusals from "./fixtures/debug-refusals.json";
import {
  decodeRemoteError,
  RemoteContractError,
  type GetWorkflowDebugContextRequest,
  type WorkflowDebugTarget,
} from "@ora/contracts";
import { appI18n } from "../../i18n/i18n-instance";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import {
  createTestClient,
  type OperationHandler,
} from "../../test/contracts-transport";
import { RunActInspector } from "./run-act-inspector";

vi.mock("../../state/hooks/use-workflow-agent-models", () => ({
  useWorkflowAgentModels: () => ({ agentModels: [] }),
}));

beforeEach(async () => {
  await appI18n.changeLanguage("en-US");
});

const graph = JSON.stringify({
  nodes: [
    {
      id: "loop",
      data: {
        kind: "loop",
        title: "Loop",
        loopConfig: {
          until: { conditions: [], logic: "and" },
          maxIterations: 5,
        },
      },
    },
  ],
  edges: [],
});
const physical = { runId: "F", nodeRunId: "attempt" };
const logical = {
  runId: "F",
  pendingTarget: { rootScopeId: "root", scopeId: "root", nodeId: "loop" },
};

function setup(
  selection: GetWorkflowDebugContextRequest,
  runStatus: "running" | "pending" = "running",
  firstCommitError: Error = new Error("reply lost"),
  kind: "loop" | "script" = "loop",
) {
  const user = userEvent.setup();
  const target: WorkflowDebugTarget = {
    nodeId: kind,
    scopeId: "root",
    round: null,
    index: null,
    containerNodeRunId: null,
    ...("nodeRunId" in selection
      ? { nodeRunId: selection.nodeRunId }
      : { rootScopeId: "root" }),
  };
  const effectiveGraph =
    kind === "script"
      ? JSON.stringify({
          nodes: [
            {
              id: "script",
              data: {
                kind: "script",
                title: "Script",
                scriptConfig: {
                  runtime: "javascript",
                  source: {
                    kind: "inline",
                    code: "function main() { return {}; }",
                  },
                  inputs: [],
                  outputs: [],
                },
              },
            },
          ],
          edges: [],
        })
      : graph;
  const context = vi
    .fn<OperationHandler<"getWorkflowDebugContext">>()
    .mockResolvedValue({ baseRevision: 5, target, graph: effectiveGraph });
  const preview = vi
    .fn<OperationHandler<"previewWorkflowDebug">>()
    .mockResolvedValue({
      previewId: "p",
      baseRevision: 5,
      target,
      keep: [],
      stop: [],
      invalidate: ["old"],
      schedule: [kind],
      predictedBranch: null,
      workspace: "keep",
      externalActionsMayRepeat: true,
    });
  const commit = vi
    .fn<OperationHandler<"commitWorkflowDebug">>()
    .mockRejectedValueOnce(firstCommitError)
    .mockImplementation(async ({ requestId }) => ({
      operationId: "op",
      requestId,
      baseRevision: 5,
      state: "applied",
      revision: 6,
    }));
  const history = vi
    .fn<OperationHandler<"getWorkflowDebugHistory">>()
    .mockResolvedValue({ entries: [] });
  const confirmScripts = vi.fn(async () => ({ confirmedCount: 2 }));
  const client = createTestClient({
    getWorkflowDebugContext: context,
    previewWorkflowDebug: preview,
    commitWorkflowDebug: commit,
    getWorkflowDebugHistory: history,
    previewWorkflowRunScriptConfirmation: async ({ runId }) => ({
      ...PREVIEW_WITH_SCRIPTS,
      runId,
    }),
    confirmWorkflowRunScripts: confirmScripts,
  });
  const wrapper = createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );
  const inspector = (selection: GetWorkflowDebugContextRequest) => (
    <RunActInspector
      runId={selection.runId}
      runStatus={runStatus}
      nodeId={kind}
      data={{
        kind,
        title: kind === "loop" ? "Loop" : "Script",
        description: "",
      }}
      state={
        "nodeRunId" in selection
          ? { status: "succeeded", nodeRunId: selection.nodeRunId }
          : { status: "inactive" }
      }
      pendingPosition={
        "pendingTarget" in selection ? selection.pendingTarget : undefined
      }
      selectedRound={null}
      onRoundChange={vi.fn()}
      artifacts={[]}
      revealedArtifactId={null}
    />
  );
  const view = render(inspector(selection), { wrapper });
  const open = () =>
    user.click(
      screen.getByRole("button", { name: "Edit and resume from here" }),
    );
  async function previewEdit() {
    await open();
    fireEvent.change(await screen.findByRole("spinbutton"), {
      target: { value: "9" },
    });
    await user.click(screen.getByRole("button", { name: "Preview changes" }));
    return screen.findByRole("button", { name: "Confirm and resume" });
  }
  return {
    user,
    history,
    context,
    preview,
    commit,
    confirmScripts,
    open,
    previewEdit,
    select: (next: GetWorkflowDebugContextRequest) =>
      view.rerender(inspector(next)),
  };
}

it("keeps a moved draft editable and can close it before any preview", async () => {
  const { user, open, select, context, preview } = setup(physical);
  await open();
  fireEvent.change(await screen.findByRole("spinbutton"), {
    target: { value: "9" },
  });
  select({ runId: "F", nodeRunId: "next" });
  expect(screen.getByRole("status")).toHaveTextContent(
    /draft still edits the original execution/i,
  );
  expect(screen.getByRole("spinbutton")).toHaveValue(9);
  expect(context).toHaveBeenCalledTimes(1);
  select(physical);
  expect(screen.queryByRole("status")).toBeNull();
  expect(screen.getByRole("spinbutton")).toHaveValue(9);
  select({ runId: "F", nodeRunId: "next" });
  await user.click(screen.getByRole("button", { name: "Close editor" }));
  expect(
    screen.getByRole("button", { name: "Edit and resume from here" }),
  ).toBeVisible();
  expect(preview).not.toHaveBeenCalled();
});

it("previews the preserved draft only after returning to its execution", async () => {
  const { user, open, select, preview } = setup(physical);
  await open();
  const iterations = await screen.findByRole("spinbutton");
  fireEvent.change(iterations, { target: { value: "9" } });

  select({ runId: "F", nodeRunId: "next" });
  const previewButton = screen.getByRole("button", { name: "Preview changes" });
  await user.click(previewButton);
  expect(preview).not.toHaveBeenCalled();
  expect(previewButton).toBeDisabled();
  expect(iterations).toBeEnabled();
  fireEvent.change(iterations, { target: { value: "10" } });
  fireEvent.submit(iterations.closest("form")!);
  expect(preview).not.toHaveBeenCalled();

  select(physical);
  expect(iterations).toHaveValue(10);
  await user.click(previewButton);
  expect(
    await screen.findByRole("button", { name: "Confirm and resume" }),
  ).toBeVisible();
  expect(preview).toHaveBeenCalledTimes(1);
  expect(preview.mock.calls[0]?.[0]).toMatchObject({
    ...physical,
    patch: [{ value: 10 }],
  });
});

it("reloads context when the preview itself is stale", async () => {
  const { user, open, preview, context, commit } = setup(physical);
  await open();
  fireEvent.change(await screen.findByRole("spinbutton"), {
    target: { value: "9" },
  });
  const initial = await context.mock.results[0]!.value;
  context.mockResolvedValue({
    ...initial,
    baseRevision: 6,
    graph: graph.replace('"maxIterations":5', '"maxIterations":7'),
  });
  preview.mockRejectedValueOnce(
    new RemoteContractError(
      { code: "workflow_debug_stale_preview", params: {}, requestId: "stale" },
      {},
    ),
  );
  await user.click(screen.getByRole("button", { name: "Preview changes" }));
  expect(await screen.findByRole("alert")).toHaveTextContent(
    /preview is stale/i,
  );
  await waitFor(() => expect(screen.getByRole("spinbutton")).toHaveValue(7));
  expect(context.mock.calls.map(([request]) => request)).toEqual([
    physical,
    physical,
  ]);
  expect(commit).not.toHaveBeenCalled();
});

it("can close and reselect after the server rejects an in-flight confirmation for a moved selection", async () => {
  const { user, previewEdit, select, commit } = setup(physical);
  const confirm = await previewEdit();
  let rejectCommit!: (reason: Error) => void;
  commit.mockReset().mockImplementationOnce(
    () =>
      new Promise((_resolve, reject) => {
        rejectCommit = reject;
      }),
  );
  await user.click(confirm);
  select({ runId: "F", nodeRunId: "next" });
  await act(async () =>
    rejectCommit(
      new RemoteContractError(
        {
          code: "workflow_debug_stale_preview",
          params: {},
          requestId: "rejected",
        },
        {},
      ),
    ),
  );
  expect(await screen.findByRole("alert")).toHaveTextContent(
    /preview is stale/i,
  );
  expect(screen.getByRole("status")).toHaveTextContent(
    /close the editor, select a position/i,
  );
  expect(screen.queryByRole("spinbutton")).toBeNull();
  expect(
    screen.queryByRole("button", { name: "Confirm and resume" }),
  ).toBeNull();
  await user.click(screen.getByRole("button", { name: "Close editor" }));
  expect(
    screen.getByRole("button", { name: "Edit and resume from here" }),
  ).toBeVisible();
});

it("keeps the editor unavailable on a pending run even with a pending position", () => {
  const { context } = setup(logical, "pending");
  expect(
    screen.queryByRole("button", { name: "Edit and resume from here" }),
  ).toBeNull();
  expect(context).not.toHaveBeenCalled();
});

it.each([physical, logical])(
  "keeps the retry and receipt across refreshed attempts for %j",
  async (selection: GetWorkflowDebugContextRequest) => {
    const { user, context, preview, commit, open, select } = setup(selection);
    await open();
    fireEvent.change(await screen.findByRole("spinbutton"), {
      target: { value: "8" },
    });
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(preview).not.toHaveBeenCalled();
    await open();
    expect(await screen.findByRole("spinbutton")).toHaveValue(5);
    expect(context.mock.calls.at(-1)?.[0]).toEqual(selection);
    fireEvent.change(screen.getByRole("spinbutton"), {
      target: { value: "9" },
    });
    await user.click(screen.getByRole("button", { name: "Preview changes" }));
    expect(await screen.findByText("old")).toBeVisible();
    expect(preview.mock.calls[0]?.[0]).toEqual({
      ...selection,
      baseRevision: 5,
      patch: [{ op: "replace", path: "/loopConfig/maxIterations", value: 9 }],
    });
    expect(commit).not.toHaveBeenCalled();
    const confirm = screen.getByRole("button", { name: "Confirm and resume" });
    await user.click(confirm);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      /Retry this request/,
    );
    select({ runId: "F", nodeRunId: "new-attempt" });
    await user.click(
      screen.getByRole("button", { name: "Confirm and resume" }),
    );
    await waitFor(() => expect(commit).toHaveBeenCalledTimes(2));
    expect(commit.mock.calls.map(([request]) => request)).toEqual([
      { runId: "F", previewId: "p", requestId: expect.any(String) },
      commit.mock.calls[0]![0],
    ]);
    expect(await screen.findByText(/revision 6/i)).toBeVisible();
    select({ runId: "F", nodeRunId: "another-attempt" });
    expect(screen.getByText(/revision 6/i)).toBeVisible();
  },
);

it("requires a new preview after leaving an unconfirmed target", async () => {
  const { user, previewEdit, select, commit, context, open } = setup(physical);
  await previewEdit();
  const next = { runId: "F", nodeRunId: "other" };
  select(next);
  expect(await screen.findByText(/selected execution changed/i)).toBeVisible();
  select(physical);
  expect(
    screen.queryByRole("button", { name: "Confirm and resume" }),
  ).toBeNull();
  expect(commit).not.toHaveBeenCalled();
  select(next);
  await user.click(screen.getByRole("button", { name: "Close editor" }));
  await open();
  await screen.findByRole("spinbutton");
  expect(context.mock.calls.at(-1)?.[0]).toEqual(next);
});

it.each([
  ["workflow_debug_stale_preview", /preview is stale/i],
  ["workflow_debug_request_conflict", /key already names another preview/i],
] as const)(
  "discards a rejected ticket and reloads context for %s",
  async (code, message) => {
    const { user, previewEdit, commit, context } = setup(physical);
    const confirm = await previewEdit();
    commit
      .mockReset()
      .mockRejectedValue(
        new RemoteContractError({ code, params: {}, requestId: "reject" }, {}),
      );
    context.mockResolvedValue({
      baseRevision: 6,
      target: {
        nodeRunId: "attempt",
        nodeId: "loop",
        scopeId: "root",
        round: null,
        index: null,
        containerNodeRunId: null,
      },
      graph: graph.replace('"maxIterations":5', '"maxIterations":7'),
    });
    await user.click(confirm);
    expect(await screen.findByRole("alert")).toHaveTextContent(message);
    expect(
      screen.queryByRole("button", { name: "Confirm and resume" }),
    ).toBeNull();
    expect(await screen.findByRole("spinbutton")).toHaveValue(7);
    expect(context.mock.calls.map(([req]) => req)).toEqual([
      physical,
      physical,
    ]);
  },
);

it("recovers a lost confirmation by request ID after first dispatch", async () => {
  const { user, previewEdit, commit, preview, history, select } =
    setup(logical);
  const confirm = await previewEdit();
  const acceptedPreview = await preview.mock.results[0]!.value;
  let loseReply!: () => void;
  commit.mockReset().mockImplementationOnce(
    () =>
      new Promise((_resolve, reject) => {
        loseReply = () => reject(new Error("reply lost"));
      }),
  );
  history.mockImplementation(async () => {
    const operation = {
      baseRevision: 5,
      revision: 6,
      requestId: commit.mock.calls[0]![0].requestId,
      operationId: "matching",
      state: "applied" as const,
    };
    const entry = {
      firstNodeRunId: "first",
      priorError: null,
      priorRunStatus: "running" as const,
      operation,
      preview: acceptedPreview,
      patch: [],
    };
    return {
      entries: [
        {
          ...entry,
          operation: { ...operation, requestId: "different", revision: 4 },
        },
        entry,
      ],
    };
  });
  await user.click(confirm);
  select({ runId: "F", nodeRunId: "first" });
  await act(async () => loseReply());
  expect(await screen.findByText(/revision 6/i)).toBeVisible();
  expect(screen.queryByText(/retry this request/i)).toBeNull();
  expect(commit).toHaveBeenCalledTimes(1);
});

// Rust verifies these envelopes against SQLite-backed coordinator.preview calls.
it.each([
  [0, "作用域 root:run-1 中的节点 out 尚不能首次派发。请检查其前置节点（x）。"],
  [1, "请确认变量 absent.value 已声明，且在所选位置有记录值。"],
  [2, "请选择本次运行的当前尝试或可到达的位置。"],
  [3, "请输入文本。"],
] as const)(
  "renders refusal %i again when the open editor changes language",
  async (index, chinese) => {
    const response = refusals[index]!;
    const { user, preview, open } = setup(physical);
    preview.mockRejectedValue(decodeRemoteError(response));
    await open();
    fireEvent.change(await screen.findByRole("spinbutton"), {
      target: { value: "8" },
    });
    await user.click(screen.getByRole("button", { name: "Preview changes" }));
    const alert = await screen.findByRole("alert");
    const path = response.params.path;
    expect(alert).toHaveTextContent(
      path
        ? `This edit was rejected at ${path}: ${response.params.reason}`
        : `The selected execution cannot be debugged: ${response.params.reason}`,
    );
    await act(() => appI18n.changeLanguage("zh-CN").then(() => undefined));
    expect(alert).toHaveTextContent(
      path
        ? `这处修改未被接受（${path}）：${chinese}`
        : `无法调试选中的执行：${chinese}`,
    );
    expect(preview).toHaveBeenCalledTimes(1);
  },
);

it("displays a missing interpreter on debug confirmation in both languages", async () => {
  const { user, previewEdit, commit } = setup(
    physical,
    "running",
    new RemoteContractError(
      {
        code: "workflow_script_interpreter_not_found",
        params: {
          nodeId: "s1",
          nodeTitle: "Workspace Script",
          runtime: "python",
        },
        requestId: "550e8400-e29b-41d4-a716-446655440002",
      },
      null,
    ),
  );
  await user.click(await previewEdit());
  const alert = await screen.findByRole("alert");
  expect(alert).toHaveTextContent(
    "The Python script interpreter required by node 'Workspace Script' was not found in PATH. Install it and ensure it is on PATH, then retry.",
  );
  await act(() => appI18n.changeLanguage("zh-CN").then(() => undefined));
  expect(alert).toHaveTextContent(
    "节点「Workspace Script」需要的 Python 脚本解释器未安装或不在 PATH 中，请安装并配置后再重试。",
  );
  expect(commit).toHaveBeenCalledTimes(1);
  await act(() => appI18n.changeLanguage("en-US").then(() => undefined));
  await user.click(screen.getByRole("button", { name: "Confirm and resume" }));
  expect(await screen.findByText(/revision 6/i)).toBeVisible();
  expect(commit.mock.calls[0]?.[0]).toEqual(commit.mock.calls[1]?.[0]);
});

it("confirms external scripts before retrying the same debug commit", async () => {
  const { previewEdit, user, commit, confirmScripts } = setup(
    physical,
    "running",
    scriptConfirmationRequired(),
  );
  await user.click(await previewEdit());
  await user.click(
    await screen.findByRole("button", { name: "Confirm & Continue" }),
  );
  await waitFor(() => expect(commit).toHaveBeenCalledTimes(2));
  expect(confirmScripts).toHaveBeenCalledExactlyOnceWith(
    {
      runId: "F",
      previewId: "p",
      confirmations: [
        { nodeId: "s1", fingerprint: "fp-s1-abc" },
        { nodeId: "s2", fingerprint: "fp-s2-def" },
      ],
    },
    undefined,
  );
  expect(commit.mock.calls[0]?.[0]).toEqual(commit.mock.calls[1]?.[0]);
});

it("discards an open script confirmation when the selected execution moves", async () => {
  const { previewEdit, user, select, commit, confirmScripts } = setup(
    physical,
    "running",
    scriptConfirmationRequired(),
  );
  await user.click(await previewEdit());
  await screen.findByRole("button", { name: "Confirm & Continue" });
  select({ runId: "F", nodeRunId: "other" });
  await waitFor(() =>
    expect(
      screen.queryByRole("button", { name: "Confirm & Continue" }),
    ).toBeNull(),
  );
  expect(await screen.findByText(/selected execution changed/i)).toBeVisible();
  expect(confirmScripts).not.toHaveBeenCalled();
  expect(commit).toHaveBeenCalledTimes(1);
  select(physical);
  expect(
    screen.queryByRole("button", { name: "Confirm and resume" }),
  ).toBeNull();
  expect(
    screen.queryByRole("dialog", { name: "Confirm External Script Execution" }),
  ).toBeNull();
});

it("requires a fresh preview and confirmation when script configuration is changed again at the same position", async () => {
  const { user, open, preview, commit, confirmScripts } = setup(
    physical,
    "running",
    scriptConfirmationRequired(),
    "script",
  );
  await open();
  fireEvent.change(
    await screen.findByRole("textbox", { name: "Script code" }),
    {
      target: { value: "function main() { return { first: true }; }" },
    },
  );
  await user.click(screen.getByRole("button", { name: "Preview changes" }));
  await user.click(
    await screen.findByRole("button", { name: "Confirm and resume" }),
  );
  const confirmDialog = await screen.findByRole("button", {
    name: "Confirm & Continue",
  });
  expect(confirmDialog).toBeEnabled();
  await user.click(screen.getByRole("button", { name: "Cancel" }));
  await user.click(screen.getByRole("button", { name: "Close editor" }));
  expect(confirmScripts).not.toHaveBeenCalled();
  const firstPreview = await preview.mock.results[0]!.value;
  preview.mockResolvedValue({ ...firstPreview, previewId: "p-new" });
  commit.mockRejectedValueOnce(scriptConfirmationRequired());
  await open();
  fireEvent.change(
    await screen.findByRole("textbox", { name: "Script code" }),
    {
      target: { value: "function main() { return { second: true }; }" },
    },
  );
  expect(
    screen.queryByRole("button", { name: "Confirm and resume" }),
  ).toBeNull();
  await user.click(screen.getByRole("button", { name: "Preview changes" }));
  await user.click(
    await screen.findByRole("button", { name: "Confirm and resume" }),
  );
  await user.click(
    await screen.findByRole("button", { name: "Confirm & Continue" }),
  );
  await waitFor(() => expect(commit).toHaveBeenCalledTimes(3));
  expect(preview.mock.calls[0]![0].patch).not.toEqual(
    preview.mock.calls[1]![0].patch,
  );
  expect(commit.mock.calls.map(([request]) => request.previewId)).toEqual([
    "p",
    "p-new",
    "p-new",
  ]);
  expect(confirmScripts).toHaveBeenCalledTimes(1);
  expect(confirmScripts).toHaveBeenCalledWith(
    expect.objectContaining({ previewId: "p-new" }),
    undefined,
  );
});

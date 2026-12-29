import { useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { Button } from "@ora/ui";
import {
  RemoteContractError,
  type GetWorkflowDebugContextRequest,
  type GetWorkflowDebugContextResponse,
  type WorkflowDebugOperation,
  type WorkflowDebugPreview,
} from "@ora/contracts";
import { parseWorkflowGraph } from "@ora/workflow-runtime";
import {
  createMockWorkflowCapabilities,
  deriveWorkflowVariableCatalog,
  normalizeWorkflowGlobalVariables,
} from "@ora/workflow-mock";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import {
  invalidateWorkflowRun,
  useWorkflowDebugHistory,
} from "../../state/data/workflow-runs";
import { useWorkflowAgentModels } from "../../state/hooks/use-workflow-agent-models";
import {
  RunNodeConfigForm,
  type RunNodeConfig,
} from "../workflow-editor/run-node-config-form";
import { DebugImpact, DebugOperation } from "./run-debug-history";
import { ScriptConfirmationDialog } from "./script-confirmation-dialog";

function formData(context: GetWorkflowDebugContextResponse) {
  const { nodes, edges, globalVariables } = parseWorkflowGraph(context.graph);
  const node = nodes.find(
    (candidate) => candidate.id === context.target.nodeId,
  );
  if (!node) return;
  const data = node.data;
  let effective: RunNodeConfig;
  if (data.kind === "agent" && data.agentConfig)
    effective = { kind: data.kind, config: data.agentConfig };
  else if (data.kind === "condition" && data.cases)
    effective = { kind: data.kind, config: { cases: data.cases } };
  else if (data.kind === "loop" && data.loopConfig)
    effective = { kind: data.kind, config: data.loopConfig };
  else if (data.kind === "iteration" && data.iterationConfig)
    effective = { kind: data.kind, config: data.iterationConfig };
  else if (data.kind === "script" && data.scriptConfig)
    effective = { kind: data.kind, config: data.scriptConfig };
  else return;
  const globals = normalizeWorkflowGlobalVariables(globalVariables);
  const variables = deriveWorkflowVariableCatalog(
    nodes,
    edges,
    node.id,
    globals,
  );
  const members = nodes.filter(
    (candidate) =>
      candidate.parentId === node.id || candidate.data.containerId === node.id,
  );
  const memberIds = new Set(members.map((member) => member.id));
  const memberOutputs = deriveWorkflowVariableCatalog(
    nodes,
    [],
    undefined,
    globals,
  ).filter((entry) => memberIds.has(entry.sourceNodeId));
  if (effective.kind === "loop") {
    variables.push(...memberOutputs);
    for (const variable of effective.config.variables ?? [])
      variables.push({
        sourceNodeId: node.id,
        selector: [node.id, variable.name],
        variableName: variable.name,
        valueType: variable.valueType,
      });
  }
  return { effective, variables, memberOutputs };
}

export function RunDebugEdit({
  selectionChanged,
  target,
  onClose,
}: {
  selectionChanged: boolean;
  target: GetWorkflowDebugContextRequest;
  onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const client = useContractsClient();
  const cache = useQueryClient();
  const models = useWorkflowAgentModels();
  const history = useWorkflowDebugHistory(target.runId);
  const [ticket, setTicket] = useState<{
    preview: WorkflowDebugPreview;
    requestId: string;
  }>();
  const [receipt, setReceipt] = useState<WorkflowDebugOperation>();
  const [error, setError] = useState<{ cause: unknown } | "uncertain">();
  const [busy, setBusy] = useState(false);
  const lock = useRef(false);
  const [selectionStage, setSelectionStage] = useState<
    "draft" | "previewed" | "reselect"
  >("draft");
  if (selectionChanged && selectionStage === "previewed")
    setSelectionStage("reselect");
  const [confirmationSent, setConfirmationSent] = useState(false);
  const [scriptConfirmOpen, setScriptConfirmOpen] = useState(false);
  const reselect = selectionStage === "reselect" && !confirmationSent;
  const draftMoved = selectionChanged && selectionStage === "draft";
  const context = useQuery({
    queryKey: ["workflowRun", "debugEditContext", target],
    queryFn: ({ signal }) =>
      client.workflowRun.debugContext(target, { signal }),
    gcTime: 0,
    refetchOnWindowFocus: false,
    retry: false,
  });
  const input = useMemo(
    () => context.data && formData(context.data),
    [context.data],
  );
  const operation =
    history.data?.find((e) => e.operation.requestId === ticket?.requestId)
      ?.operation ?? receipt;
  async function submit(
    edit: Parameters<typeof client.workflowRun.debugPreview>[0],
  ) {
    if (selectionChanged || lock.current) return;
    lock.current = true;
    setBusy(true);
    setError(undefined);
    try {
      const preview = await client.workflowRun.debugPreview(edit);
      setSelectionStage("previewed");
      setTicket({ preview, requestId: crypto.randomUUID() });
    } catch (cause) {
      setError({ cause });
      if (
        cause instanceof RemoteContractError &&
        cause.code === "workflow_debug_stale_preview"
      )
        await context.refetch();
    } finally {
      lock.current = false;
      setBusy(false);
    }
  }
  async function confirm() {
    if (!ticket || reselect || lock.current) return;
    lock.current = true;
    setBusy(true);
    setError(undefined);
    setConfirmationSent(true);
    try {
      setReceipt(
        await client.workflowRun.debugCommit({
          runId: target.runId,
          previewId: ticket.preview.previewId,
          requestId: ticket.requestId,
        }),
      );
    } catch (cause) {
      if (
        cause instanceof RemoteContractError &&
        cause.code === "workflow_script_origin_blocked"
      ) {
        setConfirmationSent(false);
        setScriptConfirmOpen(true);
      } else if (
        cause instanceof RemoteContractError &&
        cause.code === "workflow_script_interpreter_not_found"
      ) {
        setConfirmationSent(false);
        setError({ cause });
      } else if (
        cause instanceof RemoteContractError &&
        cause.code.startsWith("workflow_debug_")
      ) {
        setConfirmationSent(false);
        setTicket(undefined);
        setError({ cause });
        await context.refetch();
      } else {
        setError("uncertain");
      }
    } finally {
      invalidateWorkflowRun(cache, target.runId);
      lock.current = false;
      setBusy(false);
    }
  }
  return (
    <div className="space-y-3 text-xs">
      {draftMoved && (
        <p
          role="status"
          className="rounded-[var(--wf-radius-control)] border border-amber-500/30 bg-amber-500/[0.06] px-3 py-2 text-amber-900 dark:text-amber-200"
        >
          {t("workflowRun.debug.draftMoved")}
        </p>
      )}
      {error && !operation && (
        <p
          role="alert"
          className="rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/5 px-3 py-2 text-destructive"
        >
          {error === "uncertain"
            ? t("workflowRun.debug.uncertain")
            : localizeContractError(error.cause, t)}
        </p>
      )}
      {operation ? (
        <DebugOperation operation={operation} />
      ) : reselect ? (
        <p
          role="status"
          className="rounded-[var(--wf-radius-control)] border border-amber-500/30 bg-amber-500/[0.06] px-3 py-2 text-amber-900 dark:text-amber-200"
        >
          {t("workflowRun.debug.reselect")}
        </p>
      ) : ticket ? (
        <div className="space-y-3">
          <DebugImpact preview={ticket.preview} />
          <Button
            type="button"
            size="sm"
            className="h-8 text-xs"
            disabled={busy}
            onClick={() => void confirm()}
          >
            {t("workflowRun.debug.confirm")}
          </Button>
        </div>
      ) : context.isPending ? (
        <p role="status" className="text-muted-foreground">
          {t("workflowRun.loading")}
        </p>
      ) : context.error ? (
        <p
          role="alert"
          className="rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/5 px-3 py-2 text-destructive"
        >
          {localizeContractError(context.error, t)}
        </p>
      ) : input && context.data ? (
        <fieldset disabled={busy} className="min-w-0 space-y-3">
          <legend className="mb-1 block w-full break-all rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-3 py-2 font-mono text-[11px] text-muted-foreground">
            {context.data.target.nodeId} · {context.data.target.scopeId}{" "}
            {context.data.target.nodeRunId}
            {context.data.target.round != null &&
              " · " +
                t("workflowRun.loopRounds.round", {
                  round: context.data.target.round,
                })}
            {context.data.target.index != null &&
              " · " +
                t("workflowRun.debug.item", {
                  item: context.data.target.index + 1,
                })}
          </legend>
          <RunNodeConfigForm
            {...input}
            target={target}
            previewDisabled={selectionChanged}
            baseRevision={context.data.baseRevision}
            capabilities={createMockWorkflowCapabilities(
              i18n.resolvedLanguage === "en-US" ? "en-US" : "zh-CN",
              models.agentModels,
            )}
            onCancel={onClose}
            onSubmit={(edit) => void submit(edit)}
          />
        </fieldset>
      ) : (
        <p
          role="alert"
          className="rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/5 px-3 py-2 text-destructive"
        >
          {t("workflowRun.debug.unrecorded")}
        </p>
      )}
      {(draftMoved || reselect || ticket || context.error || !input) && (
        <Button
          type="button"
          size="sm"
          variant="outline"
          className="h-8 text-xs"
          disabled={busy}
          onClick={onClose}
        >
          {t("workflowRun.debug.close")}
        </Button>
      )}
      <ScriptConfirmationDialog
        open={scriptConfirmOpen && !reselect}
        runId={target.runId}
        previewId={ticket?.preview.previewId}
        onOpenChange={setScriptConfirmOpen}
        onConfirmed={confirm}
      />
    </div>
  );
}

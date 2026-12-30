import { useState } from "react";
import { useTranslation } from "react-i18next";
import { IconHistory, IconRefresh } from "@tabler/icons-react";
import {
  Button,
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@ora/ui";
import type {
  WorkflowDebugOperation,
  WorkflowDebugHistoryEntry,
  WorkflowDebugPreview,
} from "@ora/contracts";
import { localizeContractError } from "../../i18n/contract-error";
import { useWorkflowDebugHistory } from "../../state/data/workflow-runs";
import { RunDebugAttempt } from "./run-debug-attempt";

export function DebugOperation({
  operation,
}: {
  operation: WorkflowDebugOperation;
}) {
  const { t } = useTranslation();
  return (
    <p className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-3 py-2 text-xs text-foreground/90">
      {operation.state === "applied"
        ? t("workflowRun.debug.applied", { revision: operation.revision })
        : operation.state === "stopping"
          ? t("workflowRun.debug.stopping")
          : t("workflowRun.debug.stopFailed", {
              reason: operation.reason,
              ids: operation.unsettledNodeRunIds.join(", "),
            })}
    </p>
  );
}

export function DebugImpact({ preview: p }: { preview: WorkflowDebugPreview }) {
  const { t } = useTranslation();
  return (
    <div className="space-y-2.5 text-xs">
      <p className="break-all font-mono text-[11px] text-muted-foreground">
        {p.target.nodeId} · {p.target.scopeId} {p.target.containerNodeRunId}{" "}
        {p.target.nodeRunId}
      </p>
      {(p.target.round != null || p.target.index != null) && (
        <div className="flex flex-wrap gap-1.5">
          {p.target.round != null && (
            <span className="rounded-[var(--wf-radius-chip)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-2 py-0.5 text-[11px] font-medium tabular-nums">
              {t("workflowRun.loopRounds.round", { round: p.target.round })}
            </span>
          )}
          {p.target.index != null && (
            <span className="rounded-[var(--wf-radius-chip)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-2 py-0.5 text-[11px] font-medium tabular-nums">
              {t("workflowRun.debug.item", { item: p.target.index + 1 })}
            </span>
          )}
        </div>
      )}
      <dl className="grid grid-cols-2 gap-2">
        {(["keep", "invalidate", "stop", "schedule"] as const).map((group) => (
          <div
            key={group}
            className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/70 px-2.5 py-2"
          >
            <dt className="text-[11px] font-medium text-muted-foreground">
              {t(`workflowRun.debug.${group}`)}
            </dt>
            <dd className="mt-0.5 break-words font-mono text-[11px] text-foreground/90">
              {p[group].join(", ") || "—"}
            </dd>
          </div>
        ))}
      </dl>
      {p.predictedBranch && (
        <p className="text-muted-foreground">
          {t("workflowRun.debug.branch", { branch: p.predictedBranch })}
        </p>
      )}
      {p.memberConfigurations && (
        <details className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/60">
          <summary className="cursor-pointer px-3 py-2 text-[11.5px] font-medium text-foreground/85 hover:text-foreground">
            {t("workflowRun.debug.members")}
          </summary>
          <pre
            data-selectable
            className="max-h-56 overflow-auto border-t border-border/60 bg-[var(--wf-surface-card)] p-2.5 font-mono text-[11px] leading-5"
          >
            {JSON.stringify(p.memberConfigurations, null, 2)}
          </pre>
        </details>
      )}
      <p className="text-[11.5px] text-muted-foreground">
        {t("workflowRun.debug.files")}
      </p>
      {p.externalActionsMayRepeat && (
        <p className="rounded-[var(--wf-radius-control)] border border-amber-500/30 bg-amber-500/[0.06] px-2.5 py-1.5 text-[11.5px] text-amber-900 dark:text-amber-200">
          {t("workflowRun.debug.repeat")}
        </p>
      )}
    </div>
  );
}

function History({
  entries,
  runId,
}: {
  entries: WorkflowDebugHistoryEntry[];
  runId: string;
}) {
  const { t } = useTranslation();
  return (
    <>
      {entries.length === 0 ? (
        <p className="rounded-[var(--wf-radius-card)] border border-dashed border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/50 px-4 py-8 text-center text-xs text-muted-foreground">
          {t("workflowRun.debug.empty")}
        </p>
      ) : (
        <ol className="space-y-2.5">
          {entries.map((e) => (
            <li
              key={e.operation.operationId}
              className="overflow-hidden rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)]"
            >
              <details className="group">
                <summary className="cursor-pointer bg-[var(--wf-surface-inset)]/50 px-3.5 py-2.5 font-mono text-xs font-medium text-foreground transition-colors hover:bg-[var(--wf-surface-inset)]">
                  {e.preview.target.nodeId} · {e.operation.operationId}
                </summary>
                <div className="space-y-3 border-t border-border/60 p-3.5">
                  <DebugOperation operation={e.operation} />
                  <DebugImpact preview={e.preview} />
                  <pre
                    data-selectable
                    className="max-h-56 overflow-auto rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] p-2.5 font-mono text-[11px] leading-5"
                  >
                    {JSON.stringify(e.patch, null, 2)}
                  </pre>
                  {e.preview.target.nodeRunId && (
                    <RunDebugAttempt
                      runId={runId}
                      nodeRunId={e.preview.target.nodeRunId}
                    />
                  )}
                  {e.preview.inputSourceNodeRunId && (
                    <div className="space-y-1">
                      <p className="text-[11px] font-medium text-muted-foreground">
                        {t("workflowRun.debug.inputSource")}
                      </p>
                      <RunDebugAttempt
                        runId={runId}
                        nodeRunId={e.preview.inputSourceNodeRunId}
                      />
                    </div>
                  )}
                  {e.firstNodeRunId && (
                    <div className="space-y-1">
                      <p className="text-[11px] font-medium text-muted-foreground">
                        {t("workflowRun.debug.firstAttempt")}
                      </p>
                      <RunDebugAttempt
                        runId={runId}
                        nodeRunId={e.firstNodeRunId}
                      />
                    </div>
                  )}
                </div>
              </details>
            </li>
          ))}
        </ol>
      )}
    </>
  );
}

/** Header-mounted trigger + lazy dialog so debug history adds zero vertical chrome at rest. */
export function RunDebugHistory({ runId }: { runId: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button
        type="button"
        variant="ghost"
        size="sm"
        className="h-7 shrink-0 gap-1.5 rounded-[var(--wf-radius-control)] px-2 text-xs font-medium text-muted-foreground hover:bg-muted/70 hover:text-foreground"
        title={t("workflowRun.debug.history")}
        onClick={() => setOpen(true)}
      >
        <IconHistory className="size-3.5 shrink-0" aria-hidden="true" />
        <span className="max-w-[10rem] truncate @max-[46rem]/run-toolbar:sr-only">
          {t("workflowRun.debug.history")}
        </span>
      </Button>
      {open && (
        <Dialog
          open
          onOpenChange={(next) => {
            if (!next) setOpen(false);
          }}
        >
          <DialogContent className="flex max-h-[82vh] flex-col gap-0 overflow-hidden p-0 sm:max-w-2xl">
            <DialogHeader className="border-b border-border px-5 py-3.5">
              <DialogTitle className="text-sm font-semibold">
                {t("workflowRun.debug.history")}
              </DialogTitle>
            </DialogHeader>
            <PersistedHistory runId={runId} />
          </DialogContent>
        </Dialog>
      )}
    </>
  );
}

function PersistedHistory({ runId }: { runId: string }) {
  const { t } = useTranslation();
  const query = useWorkflowDebugHistory(runId);
  return (
    <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-5 text-xs">
      <div className="flex items-center justify-end">
        <Button
          type="button"
          size="sm"
          variant="outline"
          className="h-7 gap-1.5 text-xs"
          disabled={query.isFetching}
          onClick={() => void query.refetch()}
        >
          <IconRefresh className="size-3.5" aria-hidden="true" />
          {t("workflowRun.debug.refresh")}
        </Button>
      </div>
      {query.data && <History entries={query.data} runId={runId} />}
      {query.isPending && (
        <p role="status" className="text-muted-foreground">
          {t("workflowRun.loading")}
        </p>
      )}
      {query.error && (
        <p
          role="alert"
          className="rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/5 px-3 py-2 text-destructive"
        >
          {localizeContractError(query.error, t)}
        </p>
      )}
    </div>
  );
}

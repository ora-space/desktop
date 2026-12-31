import { useState } from "react";
import { useTranslation } from "react-i18next";
import { IconListDetails, IconRefresh } from "@tabler/icons-react";
import {
  Button,
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@ora/ui";
import type { WorkflowSessionExecution } from "../../state/data/workflow-session-executions";
import {
  BindingTimeline,
  SessionInformationDialog,
} from "../chat/session-information";
import { useSessionBindingBatch } from "../../state/data/session-bindings";

/** Run-only, opt-in execution index. A shared session is fetched once but never merges rows. */
export function RunSessionIndex({
  runId,
  executions,
}: {
  runId: string;
  executions: WorkflowSessionExecution[];
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button
        type="button"
        variant="ghost"
        size="sm"
        className="h-7 shrink-0 gap-1.5 rounded-[var(--wf-radius-control)] px-2 text-xs font-medium text-muted-foreground hover:bg-muted/70 hover:text-foreground"
        title={t("chat.bindingRunIndex")}
        onClick={() => setOpen(true)}
      >
        <IconListDetails className="size-3.5 shrink-0" aria-hidden="true" />
        <span className="max-w-[9rem] truncate @max-[46rem]/run-toolbar:sr-only">
          {t("chat.bindingRunIndex")}
        </span>
      </Button>
      {open && (
        <IndexDialog
          key={runId}
          runId={runId}
          executions={executions}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}

/** Scoped batch queries and selection disappear when the run changes or the index closes. */
function IndexDialog({
  runId,
  executions,
  onClose,
}: {
  runId: string;
  executions: WorkflowSessionExecution[];
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [selected, setSelected] = useState<string>();
  const query = useSessionBindingBatch(
    runId,
    executions.flatMap((row) => (row.sessionId ? [row.sessionId] : [])),
  );
  const bindings = new Map(
    (query.data ?? []).map((item) => [item.sessionId, item]),
  );
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <DialogContent className="flex max-h-[85vh] flex-col gap-0 overflow-hidden p-0 sm:max-w-5xl">
        <DialogHeader className="flex flex-row items-center justify-between gap-3 border-b border-border px-5 py-3.5 pr-12">
          <DialogTitle className="text-sm font-semibold">
            {t("chat.bindingRunIndex")}
          </DialogTitle>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-7 gap-1.5 text-xs"
            onClick={() => void query.refetch()}
          >
            <IconRefresh className="size-3.5" aria-hidden="true" />
            {t("chat.bindingRefresh")}
          </Button>
        </DialogHeader>
        <div className="min-h-0 flex-1 space-y-3 overflow-auto p-5">
          {query.isPending && (
            <p className="text-xs text-muted-foreground">
              {t("chat.bindingLoading")}
            </p>
          )}
          {query.isError && (
            <p
              role="alert"
              className="rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/5 px-3 py-2 text-xs text-destructive"
            >
              {t("chat.bindingUnavailable")}
            </p>
          )}
          <div className="overflow-x-auto rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)]">
            <table className="w-full text-left text-xs">
              <thead className="border-b border-border/70 bg-[var(--wf-surface-inset)] text-[11px] font-medium text-muted-foreground">
                <tr>
                  {[
                    "bindingNode",
                    "bindingRound",
                    "bindingAttempt",
                    "bindingStatus",
                    "bindingSessions",
                  ].map((key) => (
                    <th className="px-3 py-2 font-medium" key={key}>
                      {t(`chat.${key}`)}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody className="divide-y divide-border/60">
                {executions.map((row) => (
                  <tr
                    key={row.key}
                    className="align-top transition-colors hover:bg-[var(--wf-surface-inset)]/45"
                  >
                    <td className="px-3 py-2.5">
                      <p className="font-medium text-foreground">
                        {row.nodeId}
                      </p>
                      <small className="break-all font-mono text-[10.5px] text-muted-foreground">
                        {row.scopeId}
                      </small>
                    </td>
                    <td className="px-3 py-2.5 tabular-nums">
                      {row.iteration === undefined &&
                      row.loopRound === undefined ? (
                        <span className="text-muted-foreground">—</span>
                      ) : (
                        <>
                          {row.iteration !== undefined && (
                            <p>
                              {t("workflowRun.theater.roundOption", {
                                round: row.iteration + 1,
                              })}
                            </p>
                          )}
                          {row.loopRound !== undefined && (
                            <p>
                              {t("workflowRun.loopRounds.round", {
                                round: row.loopRound,
                              })}
                            </p>
                          )}
                        </>
                      )}
                    </td>
                    <td className="px-3 py-2.5 tabular-nums">
                      {row.attempt ?? t("chat.bindingUnknown")}
                    </td>
                    <td className="px-3 py-2.5">
                      {t(`workflowRun.status.${row.status}`, {
                        defaultValue: row.status,
                      })}
                    </td>
                    <td className="min-w-64 px-3 py-2.5">
                      {row.sessionId ? (
                        <div className="space-y-1.5">
                          <Button
                            type="button"
                            variant="link"
                            size="sm"
                            className="h-auto max-w-full justify-start p-0 font-mono text-xs break-all whitespace-normal"
                            onClick={() => setSelected(row.sessionId)}
                          >
                            {row.sessionId}
                          </Button>
                          {query.isPending ? (
                            <p className="text-[11px] text-muted-foreground">
                              {t("chat.bindingLoading")}
                            </p>
                          ) : (
                            <details className="rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/50 px-2.5 py-1.5">
                              <summary className="cursor-pointer text-[11px] font-medium text-muted-foreground hover:text-foreground">
                                {t("chat.bindingTimeline")}
                              </summary>
                              <div className="mt-2">
                                <BindingTimeline
                                  result={bindings.get(row.sessionId)}
                                />
                              </div>
                            </details>
                          )}
                        </div>
                      ) : (
                        <span className="text-muted-foreground">
                          {t("chat.bindingNoSession")}
                        </span>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
        {selected && (
          <SessionInformationDialog
            key={selected}
            sessionId={selected}
            onClose={() => setSelected(undefined)}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Button,
  Label,
  Textarea,
} from "@ora/ui";
import type { GraphWorkflowNodeState } from "@ora/workflow-runtime";
import {
  useCompleteWorkflowNode,
  useRetryBlockedWorkflowNode,
} from "../../state/data/workflow-runs";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";

export function RunTaskVerdict({
  runId,
  nodeId,
  nodeRunId,
  verdict,
  blocked,
}: {
  runId?: string;
  nodeId: string;
  nodeRunId?: string;
  verdict: NonNullable<GraphWorkflowNodeState["taskVerdict"]>;
  blocked: boolean;
}) {
  const { t } = useTranslation();
  const id = useId();
  const [additionalPrompt, setAdditionalPrompt] = useState("");
  const [confirmForce, setConfirmForce] = useState(false);
  const retry = useRetryBlockedWorkflowNode();
  const complete = useCompleteWorkflowNode();
  const showError = useContractErrorToast();
  const pending = retry.isPending || complete.isPending;
  const details = (
    <div className="mt-2 space-y-2 text-xs">
      <p className="whitespace-pre-wrap break-words">{verdict.criteria}</p>
      {verdict.reason && (
        <p className="whitespace-pre-wrap break-words">{verdict.reason}</p>
      )}
      {verdict.unmetCriteria.length > 0 && (
        <ul className="list-disc space-y-1 break-words ps-4">
          {verdict.unmetCriteria.map((criterion, index) => (
            <li key={index}>{criterion}</li>
          ))}
        </ul>
      )}
    </div>
  );

  if (!blocked) {
    return (
      <details className="rounded-md border p-3">
        <summary
          className={
            verdict.status === "passed"
              ? "text-xs font-medium text-emerald-700 dark:text-emerald-300"
              : "text-xs font-medium"
          }
        >
          {t("workflowRun.taskVerdict." + verdict.status)}
        </summary>
        {details}
      </details>
    );
  }

  return (
    <section className="space-y-3 rounded-md border border-amber-500/40 bg-amber-500/5 p-3">
      <h3 className="text-xs font-semibold">
        {t("workflowRun.taskVerdict." + verdict.status)}
      </h3>
      {details}
      {runId && nodeRunId && (
        <>
          <Label htmlFor={id}>
            {t("workflowRun.taskVerdict.additionalPrompt")}
          </Label>
          <Textarea
            id={id}
            value={additionalPrompt}
            maxLength={4000}
            disabled={pending}
            onChange={(event) => setAdditionalPrompt(event.target.value)}
          />
          <div className="flex flex-wrap gap-2">
            <Button
              type="button"
              size="sm"
              disabled={pending}
              onClick={() =>
                retry.mutate(
                  { runId, nodeRunId, additionalPrompt },
                  { onError: (error) => showError(error) },
                )
              }
            >
              {t("workflowRun.taskVerdict.retry")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={pending || !verdict.candidateValid}
              onClick={() => setConfirmForce(true)}
            >
              {t("workflowRun.taskVerdict.force")}
            </Button>
          </div>
          {!verdict.candidateValid && (
            <p className="text-xs text-muted-foreground">
              {t("workflowRun.taskVerdict.cannotForce")}
            </p>
          )}
          <AlertDialog open={confirmForce} onOpenChange={setConfirmForce}>
            <AlertDialogContent>
              <AlertDialogHeader>
                <AlertDialogTitle>
                  {t("workflowRun.taskVerdict.force")}
                </AlertDialogTitle>
                <AlertDialogDescription>
                  {t("workflowRun.taskVerdict.forceDescription")}
                </AlertDialogDescription>
              </AlertDialogHeader>
              <AlertDialogFooter>
                <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
                <AlertDialogAction
                  disabled={pending}
                  onClick={() =>
                    complete.mutate(
                      { runId, nodeId, nodeRunId, force: true },
                      { onError: (error) => showError(error) },
                    )
                  }
                >
                  {t("workflowRun.taskVerdict.force")}
                </AlertDialogAction>
              </AlertDialogFooter>
            </AlertDialogContent>
          </AlertDialog>
        </>
      )}
    </section>
  );
}

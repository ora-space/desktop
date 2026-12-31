import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  Button,
} from "@ora/ui";
import type { WorkflowAgentModel } from "@ora/workflow-mock";
import type { WorkflowAgentModelsCatalog } from "../../state/hooks/use-workflow-agent-models";
import { valid } from "./creation-model";

/** Mounted only for a pending creation. Cancelling consumes the intent too. */
export function NewAgentModelDialog({
  catalog,
  preferred,
  finish,
}: {
  catalog: WorkflowAgentModelsCatalog;
  preferred?: WorkflowAgentModel;
  finish: (choice?: WorkflowAgentModel) => void;
}) {
  const { t } = useTranslation();
  const consumed = useRef(false);
  useEffect(() => {
    if (!preferred || consumed.current) return;
    // Let the editor finish syncing its draft ref before applying the edit.
    let cancelled = false;
    queueMicrotask(() => {
      if (cancelled || consumed.current) return;
      consumed.current = true;
      finish(preferred);
    });
    return () => {
      cancelled = true;
    };
  }, [preferred, finish]);
  function choose(model?: WorkflowAgentModel) {
    if (consumed.current) return;
    consumed.current = true;
    finish(model);
  }
  const choices = catalog.agentModels.filter(
    (m) =>
      valid(m.agentCli) &&
      valid(m.modelId) &&
      catalog.cliStatus[m.agentCli]?.isError === false &&
      !catalog.cliStatus[m.agentCli]?.isRefetchError &&
      !catalog.cliStatus[m.agentCli]?.isLoading &&
      !catalog.cliStatus[m.agentCli]?.isFetching,
  );
  const loading =
    catalog.isLoading ||
    Object.values(catalog.cliStatus).some((s) => s.isFetching || s.isLoading);
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) choose();
      }}
    >
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t("settings.workflow.field.agentModel")}</DialogTitle>
          <DialogDescription>
            {catalog.missingWorkspace
              ? t("settings.workflow.creationWorkspace")
              : choices.length
                ? t("settings.workflow.chooseCreationModel")
                : loading
                  ? t("chat.modelSelector.loading")
                  : t("settings.workflow.noAvailableAgentModels")}
          </DialogDescription>
        </DialogHeader>
        {(choices.length > 0 || loading) && (
          <div className="flex max-h-64 flex-col overflow-y-auto">
            {catalog.agents
              .filter(
                (a) =>
                  catalog.cliStatus[a.agentRef]?.isLoading ||
                  catalog.cliStatus[a.agentRef]?.isFetching,
              )
              .map((a) => (
                <span key={a.agentRef} role="status">
                  {a.label} · {t("chat.modelSelector.loading")}
                </span>
              ))}
            {choices.map((m) => (
              <Button
                key={JSON.stringify([m.agentCli, m.modelId])}
                className="justify-start"
                variant="ghost"
                onClick={() => choose(m)}
              >
                {m.label}
              </Button>
            ))}
          </div>
        )}
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={() => choose()}>
            {t("common.cancel")}
          </Button>
          {!loading && !catalog.missingWorkspace && (
            <Button onClick={catalog.refetch}>{t("common.retry")}</Button>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

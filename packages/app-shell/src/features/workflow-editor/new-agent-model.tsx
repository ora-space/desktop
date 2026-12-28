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
    consumed.current = true;
    finish(preferred);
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
      !catalog.cliStatus[m.agentCli]?.isError,
  );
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
            {catalog.isLoading
              ? t("chat.modelSelector.loading")
              : choices.length
                ? t("settings.workflow.chooseCreationModel")
                : t("settings.workflow.noAvailableAgentModels")}
          </DialogDescription>
        </DialogHeader>
        {!catalog.isLoading && (
          <div className="flex max-h-64 flex-col overflow-y-auto">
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
          {!catalog.isLoading && (
            <Button onClick={catalog.refetch}>{t("common.retry")}</Button>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

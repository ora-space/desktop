import { useId } from "react";
import { useTranslation } from "react-i18next";
import { Label, Switch, Textarea } from "@ora/ui";
import {
  workflowAgentConfigVersion,
  workflowAgentFailureBlockIssue,
  type WorkflowAgentConfig,
} from "@ora/workflow-mock";

export function WorkflowAgentFailureBlockField({
  config,
  inContainer,
  onChange,
}: {
  config: WorkflowAgentConfig;
  inContainer: boolean;
  onChange: (config: WorkflowAgentConfig) => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  const block = config.failureBlock;
  const unavailable = config.interactive === true || inContainer;
  const invalid =
    block != null &&
    workflowAgentFailureBlockIssue(config, inContainer) !== null;

  function update(failureBlock: WorkflowAgentConfig["failureBlock"]) {
    const next = { ...config, failureBlock };
    onChange({ ...next, schemaVersion: workflowAgentConfigVersion(next) });
  }

  return (
    <div className="space-y-2">
      <div className="flex items-center justify-between gap-3">
        <Label htmlFor={id} className="text-[11px]">
          {t("settings.workflow.failureBlock.toggle")}
        </Label>
        <Switch
          id={id}
          checked={block != null}
          disabled={unavailable && block == null}
          onCheckedChange={(enabled) =>
            update(enabled ? { criteria: "" } : undefined)
          }
        />
      </div>
      {unavailable ? (
        <p className="text-xs text-muted-foreground">
          {t("settings.workflow.failureBlock.unavailable")}
        </p>
      ) : block != null ? (
        <div className="space-y-2">
          <Label htmlFor={id + "-criteria"} className="text-[11px]">
            {t("settings.workflow.failureBlock.criteria")}
          </Label>
          <Textarea
            id={id + "-criteria"}
            value={block.criteria ?? ""}
            aria-invalid={invalid}
            placeholder={t("settings.workflow.failureBlock.example")}
            onChange={(event) => update({ criteria: event.target.value })}
          />
          <p className="text-xs text-muted-foreground">
            {t(
              invalid
                ? "settings.workflow.failureBlock.invalid"
                : "settings.workflow.failureBlock.requiresMcp",
            )}
          </p>
        </div>
      ) : null}
    </div>
  );
}

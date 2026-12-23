import { useId } from "react";
import { useTranslation } from "react-i18next";
import { Label, Switch } from "@ora/ui";
import {
  workflowAgentConfigVersion,
  type WorkflowAgentConfig,
} from "@ora/workflow-mock";

/**
 * Optional node-handoff switch. Enabling writes schema version 6; disabling removes the field
 * and recomputes the lowest version the remaining configuration needs.
 */
export function WorkflowAgentHandoffField({
  config,
  inContainer = false,
  onChange,
}: {
  config: WorkflowAgentConfig;
  inContainer?: boolean;
  onChange: (config: WorkflowAgentConfig) => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  const enabled = config.handoff === true;

  function update(nextEnabled: boolean) {
    if (nextEnabled) {
      const next = { ...config, handoff: true };
      onChange({
        ...next,
        schemaVersion: workflowAgentConfigVersion(
          { ...next, handoff: true },
          inContainer,
        ),
      });
      return;
    }
    const rest = { ...config };
    delete rest.handoff;
    onChange({
      ...rest,
      schemaVersion: workflowAgentConfigVersion(rest, inContainer),
    });
  }

  return (
    <div className="space-y-2">
      <div className="flex items-center justify-between gap-3">
        <Label htmlFor={id} className="text-[11px]">
          {t("settings.workflow.handoff.toggle")}
        </Label>
        <Switch
          id={id}
          checked={enabled}
          onCheckedChange={(next) => update(next === true)}
        />
      </div>
      <p className="text-xs leading-5 text-muted-foreground">
        {t("settings.workflow.handoff.hint")}
      </p>
    </div>
  );
}

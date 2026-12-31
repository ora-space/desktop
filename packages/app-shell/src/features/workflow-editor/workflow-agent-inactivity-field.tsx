import { useTranslation } from "react-i18next";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@ora/ui";
import {
  WORKFLOW_WAIT_MINUTES,
  type WorkflowAgentConfig,
} from "@ora/workflow-mock";
import {
  InspectorField,
  WORKFLOW_FIELD_HELPER_CLASS,
} from "./workflow-form-fields";

/** Edits silence handling independently of node failure retries, including interactive nodes. */
export function WorkflowAgentInactivityField({
  config,
  onChange,
}: {
  config: WorkflowAgentConfig;
  onChange: (config: WorkflowAgentConfig) => void;
}) {
  const { t } = useTranslation();
  const value = config.promptInactivity ?? "timeout";

  return (
    <InspectorField
      label={t("settings.workflow.field.promptInactivity")}
      htmlFor="workflow-agent-prompt-inactivity"
    >
      <Select
        value={value}
        onValueChange={(promptInactivity) => {
          if (
            promptInactivity === "timeout" ||
            promptInactivity === "wait" ||
            promptInactivity === "unbounded"
          ) {
            onChange({ ...config, promptInactivity });
          }
        }}
      >
        <SelectTrigger
          id="workflow-agent-prompt-inactivity"
          className="h-8 w-full"
          aria-describedby="workflow-agent-prompt-inactivity-hint"
        >
          <SelectValue>
            {t(`settings.workflow.promptInactivity.${value}`)}
          </SelectValue>
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="timeout">
            {t("settings.workflow.promptInactivity.timeout")}
          </SelectItem>
          <SelectItem value="wait">
            {t("settings.workflow.promptInactivity.wait")}
          </SelectItem>
          <SelectItem value="unbounded">
            {t("settings.workflow.promptInactivity.unbounded")}
          </SelectItem>
        </SelectContent>
      </Select>
      <p
        id="workflow-agent-prompt-inactivity-hint"
        className={WORKFLOW_FIELD_HELPER_CLASS}
      >
        {t("settings.workflow.promptInactivity.hint", {
          minutes: WORKFLOW_WAIT_MINUTES,
        })}
      </p>
    </InspectorField>
  );
}

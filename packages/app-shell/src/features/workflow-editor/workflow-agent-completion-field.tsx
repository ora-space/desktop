import { useTranslation } from "react-i18next";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Switch,
} from "@ora/ui";
import {
  workflowAgentConfigVersion,
  type WorkflowAgentConfig,
} from "@ora/workflow-mock";
import {
  InspectorField,
  WORKFLOW_FIELD_HELPER_CLASS,
  WORKFLOW_SWITCH_CLASS,
} from "./workflow-form-fields";

/** Chooses how an interactive node decides its settled turn is complete. */
export function WorkflowAgentCompletionField({
  config,
  inContainer = false,
  onChange,
}: {
  config: WorkflowAgentConfig;
  inContainer?: boolean;
  onChange: (config: WorkflowAgentConfig) => void;
}) {
  const { t } = useTranslation();
  // An interactive node without an explicit policy reads as the new default, matching what the
  // save normalizer writes; legacy frozen graphs are untouched until the editor saves them.
  const value = config.completionSignal === "end_turn" ? "end_turn" : "agent";
  // The runtime checklist requires the agent completion signal, so the legacy end_turn option is
  // disabled exactly like it is when a task verdict is enabled.
  const checklistEnabled =
    typeof config.completion === "object" &&
    config.completion !== null &&
    config.completion.checklist === true;
  const endTurnDisabled = config.failureBlock != null || checklistEnabled;

  return (
    <>
      <InspectorField
        label={t("settings.workflow.field.completionSignal")}
        htmlFor="workflow-agent-completion-signal"
      >
        <Select
          value={value}
          onValueChange={(completionSignal) => {
            if (completionSignal === "agent") {
              const next = { ...config, completionSignal: "agent" as const };
              onChange({
                ...next,
                schemaVersion: workflowAgentConfigVersion(next, inContainer),
              });
            } else if (
              completionSignal === "end_turn" &&
              config.failureBlock == null &&
              !checklistEnabled
            ) {
              const next: WorkflowAgentConfig = {
                ...config,
                completionSignal: "end_turn" as const,
              };
              delete next.autoAcceptAgentCompletion;
              onChange({
                ...next,
                schemaVersion: workflowAgentConfigVersion(next, inContainer),
              });
            }
          }}
        >
          <SelectTrigger
            id="workflow-agent-completion-signal"
            className="h-8 w-full"
            aria-describedby={
              checklistEnabled
                ? "workflow-agent-completion-signal-hint workflow-agent-completion-signal-checklist-hint"
                : "workflow-agent-completion-signal-hint"
            }
          >
            <SelectValue>
              {t(`settings.workflow.completionSignal.${value}`)}
            </SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="end_turn" disabled={endTurnDisabled}>
              {t("settings.workflow.completionSignal.end_turn")}
            </SelectItem>
            <SelectItem value="agent">
              {t("settings.workflow.completionSignal.agent")}
            </SelectItem>
          </SelectContent>
        </Select>
        <p
          id="workflow-agent-completion-signal-hint"
          className={WORKFLOW_FIELD_HELPER_CLASS}
        >
          {t("settings.workflow.completionSignal.hint")}
        </p>
        {checklistEnabled && (
          <p
            id="workflow-agent-completion-signal-checklist-hint"
            role="status"
            className="text-[10px] leading-relaxed text-muted-foreground"
          >
            {t("settings.workflow.completionSignal.checklistRequiresAgent")}
          </p>
        )}
      </InspectorField>
      {value === "agent" && (
        <div className="flex items-start justify-between gap-3">
          <div className="min-w-0 space-y-1">
            <p className="text-[12.5px] font-medium text-foreground/90">
              {t("settings.workflow.field.autoAcceptAgentCompletion")}
            </p>
            <p className={WORKFLOW_FIELD_HELPER_CLASS}>
              {t("settings.workflow.autoAcceptAgentCompletion.hint")}
            </p>
          </div>
          <Switch
            id="workflow-agent-auto-accept-completion"
            className={WORKFLOW_SWITCH_CLASS}
            checked={config.autoAcceptAgentCompletion ?? false}
            onCheckedChange={(autoAcceptAgentCompletion) => {
              // The switch is only rendered for the agent policy; make that policy explicit when
              // the node relied on the default so the saved graph stays self-describing.
              const next = {
                ...config,
                completionSignal: config.completionSignal ?? ("agent" as const),
                autoAcceptAgentCompletion,
              };
              onChange({
                ...next,
                schemaVersion: workflowAgentConfigVersion(next, inContainer),
              });
            }}
          />
        </div>
      )}
    </>
  );
}

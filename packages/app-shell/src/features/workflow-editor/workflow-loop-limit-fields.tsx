import { useTranslation } from "react-i18next";
import type { WorkflowLoopConfig } from "@ora/workflow-mock";
import { Input, Label, Switch } from "@ora/ui";
import {
  InspectorField,
  WORKFLOW_FIELD_HELPER_CLASS,
  WORKFLOW_SWITCH_CLASS,
} from "./workflow-form-fields";

/** Keeps the safety ceiling and its exhaustion policy together in the Loop inspector. */
export function WorkflowLoopLimitFields<
  T extends Pick<WorkflowLoopConfig, "maxIterations" | "maxIterationsBehavior">,
>({
  config,
  onChange,
  showExhaustionPolicy = true,
}: {
  showExhaustionPolicy?: boolean;
  config: T | undefined;
  onChange: (config: T) => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="space-y-3.5">
      <InspectorField
        label={t("settings.workflow.field.maxIterations")}
        htmlFor="workflow-node-max-iterations"
      >
        <Input
          id="workflow-node-max-iterations"
          type="number"
          min={1}
          max={100}
          className="h-8 tabular-nums"
          value={config?.maxIterations ?? 3}
          disabled={config === undefined}
          onChange={(event) => {
            const parsed = Number(event.target.value);
            if (config === undefined || !Number.isFinite(parsed)) return;
            onChange({
              ...config,
              maxIterations: Math.min(100, Math.max(1, Math.trunc(parsed))),
            });
          }}
        />
      </InspectorField>
      {showExhaustionPolicy && (
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-3">
            <Label
              htmlFor="workflow-loop-interrupt-at-limit"
              className="text-[12.5px] font-medium text-foreground/90"
            >
              {t("settings.workflow.loop.interruptAtLimit")}
            </Label>
            <Switch
              id="workflow-loop-interrupt-at-limit"
              className={WORKFLOW_SWITCH_CLASS}
              checked={(config?.maxIterationsBehavior ?? "fail") === "fail"}
              disabled={config === undefined}
              aria-describedby="workflow-loop-limit-hint"
              onCheckedChange={(checked) => {
                if (config === undefined) return;
                onChange({
                  ...config,
                  maxIterationsBehavior: checked ? "fail" : "succeed",
                });
              }}
            />
          </div>
          <p
            id="workflow-loop-limit-hint"
            className={WORKFLOW_FIELD_HELPER_CLASS}
          >
            {t("settings.workflow.loop.limitHint")}
          </p>
        </div>
      )}
    </div>
  );
}

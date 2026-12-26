import { useState } from "react";
import { IconPlus, IconTrash, IconVariable } from "@tabler/icons-react";
import { useTranslation } from "react-i18next";
import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@ora/ui";
import {
  formatWorkflowVariableValue,
  normalizeWorkflowVariableValue,
  normalizeWorkflowGlobalVariables,
  parseWorkflowVariableValueText,
  WORKFLOW_VARIABLE_VALUE_TYPES,
  workflowVariableValueExample,
  type WorkflowGlobalVariable,
  type WorkflowVariableValueType,
} from "@ora/workflow-mock";
import {
  WORKFLOW_FIELD_ERROR_CLASS,
  WORKFLOW_FIELD_HELPER_CLASS,
  WorkflowAddItemButton,
} from "./workflow-form-fields";

const SYSTEM_GLOBALS = new Set(["sys.workflow_id", "sys.timestamp"]);
interface WorkflowGlobalVariablesDialogProps {
  open: boolean;
  variables: WorkflowGlobalVariable[];
  onOpenChange: (open: boolean) => void;
  onSave: (variables: WorkflowGlobalVariable[]) => void;
}

/** Edits workflow-wide variables while protecting runtime-owned system declarations. */
export function WorkflowGlobalVariablesDialog({
  open,
  variables,
  onOpenChange,
  onSave,
}: WorkflowGlobalVariablesDialogProps) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState(() =>
    normalizeWorkflowGlobalVariables(variables),
  );
  const hasInvalidCustomVariables = draft.some(
    (variable) =>
      !isSystemGlobal(variable) &&
      (!variable.name.includes(".") ||
        variable.value === undefined ||
        !normalizeWorkflowVariableValue(variable.value, variable.valueType)
          .valid),
  );

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>{t("settings.workflow.globalVariables")}</DialogTitle>
          <DialogDescription>
            {t("settings.workflow.globalVariablesDescription")}
          </DialogDescription>
        </DialogHeader>
        <div className="max-h-[60vh] space-y-5 overflow-y-auto pr-1">
          <section className="space-y-2.5">
            <div>
              <h3 className="text-[13px] font-semibold text-foreground">
                {t("settings.workflow.systemVariables")}
              </h3>
              <p className={`mt-1 ${WORKFLOW_FIELD_HELPER_CLASS}`}>
                {t("settings.workflow.systemVariablesDescription")}
              </p>
            </div>
            {draft.filter(isSystemGlobal).map((variable) => (
              <div
                key={variable.name}
                className="rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-card)] px-3 py-2.5 shadow-xs"
              >
                <div className="flex items-center gap-1.5 text-sm">
                  <IconVariable className="size-4 text-amber-600 dark:text-amber-400" />
                  <code className="text-[13px] font-semibold text-foreground">
                    {variable.name}
                  </code>
                  <span className="font-mono text-[11px] font-medium capitalize text-muted-foreground">
                    {variable.valueType}
                  </span>
                </div>
                <p className={`mt-1 ${WORKFLOW_FIELD_HELPER_CLASS}`}>
                  {t(
                    variable.name === "sys.workflow_id"
                      ? "settings.workflow.workflowIdDescription"
                      : "settings.workflow.timestampDescription",
                  )}
                </p>
              </div>
            ))}
          </section>

          <section className="space-y-2.5">
            <div>
              <h3 className="text-[13px] font-semibold text-foreground">
                {t("settings.workflow.customVariables")}
              </h3>
              <p className={`mt-1 ${WORKFLOW_FIELD_HELPER_CLASS}`}>
                {t("settings.workflow.customVariablesDescription")}
              </p>
            </div>
            {draft.map((variable, index) => {
              if (SYSTEM_GLOBALS.has(variable.name)) {
                return null;
              }
              return (
                <div
                  // The name is editable, so the row position stays stable while the user types.
                  key={index}
                  className="space-y-1.5 rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] p-2"
                >
                  <div className="grid grid-cols-[minmax(0,1.5fr)_minmax(130px,0.75fr)_minmax(0,1.5fr)_32px] items-center gap-2">
                    <Input
                      className="h-8"
                      value={variable.name}
                      required
                      aria-invalid={!variable.name.includes(".")}
                      aria-label={t("settings.workflow.globalVariableName", {
                        index: index + 1,
                      })}
                      placeholder="global.variable_name"
                      onChange={(event) =>
                        updateVariable(index, { name: event.target.value })
                      }
                    />
                    <Select
                      value={variable.valueType}
                      onValueChange={(valueType) => {
                        if (isValueType(valueType)) {
                          updateVariable(index, {
                            valueType,
                            value: undefined,
                          });
                        }
                      }}
                    >
                      <SelectTrigger
                        className="h-8 w-full"
                        aria-label={t("settings.workflow.globalVariableType", {
                          index: index + 1,
                        })}
                      >
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {WORKFLOW_VARIABLE_VALUE_TYPES.map((valueType) => (
                          <SelectItem key={valueType} value={valueType}>
                            {valueType}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    <Input
                      className="h-8"
                      value={formatWorkflowVariableValue(
                        variable.value,
                        variable.valueType,
                      )}
                      required
                      aria-invalid={
                        variable.value === undefined ||
                        !normalizeWorkflowVariableValue(
                          variable.value,
                          variable.valueType,
                        ).valid
                      }
                      type={
                        variable.valueType === "secret" ? "password" : "text"
                      }
                      aria-label={t("settings.workflow.globalVariableValue", {
                        index: index + 1,
                      })}
                      placeholder={t("settings.workflow.valueExample", {
                        example: workflowVariableValueExample(
                          variable.valueType,
                        ),
                      })}
                      onChange={(event) => {
                        const result = parseWorkflowVariableValueText(
                          event.target.value,
                          variable.valueType,
                        );
                        updateVariable(index, {
                          value: result.valid
                            ? result.value
                            : event.target.value,
                        });
                      }}
                    />
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-sm"
                      className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                      aria-label={t("settings.workflow.removeGlobalVariable", {
                        index: index + 1,
                      })}
                      onClick={() =>
                        setDraft((current) =>
                          current.filter((_, candidate) => candidate !== index),
                        )
                      }
                    >
                      <IconTrash className="size-3.5" />
                    </Button>
                  </div>
                  {variable.value !== undefined &&
                    !normalizeWorkflowVariableValue(
                      variable.value,
                      variable.valueType,
                    ).valid && (
                      <p className={`px-1 ${WORKFLOW_FIELD_ERROR_CLASS}`}>
                        {t("settings.workflow.variableValueInvalid", {
                          type: variable.valueType,
                        })}
                      </p>
                    )}
                </div>
              );
            })}
            <WorkflowAddItemButton
              onClick={() =>
                setDraft((current) => [
                  ...current,
                  {
                    name: "",
                    valueType: "string",
                  },
                ])
              }
            >
              <IconPlus className="size-3.5" />
              {t("settings.workflow.addGlobalVariable")}
            </WorkflowAddItemButton>
          </section>
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            {t("common.cancel")}
          </Button>
          <Button
            disabled={hasInvalidCustomVariables}
            onClick={() => {
              onSave(
                normalizeWorkflowGlobalVariables(
                  draft.filter((variable) => variable.name.includes(".")),
                ),
              );
              onOpenChange(false);
            }}
          >
            {t("common.save")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );

  /** Applies one field edit without changing other variable declarations. */
  function updateVariable(
    index: number,
    patch: Partial<WorkflowGlobalVariable>,
  ): void {
    setDraft((current) =>
      current.map((variable, candidate) =>
        candidate === index ? { ...variable, ...patch } : variable,
      ),
    );
  }
}

/** Identifies declarations whose values and types belong to the workflow runtime. */
function isSystemGlobal(variable: WorkflowGlobalVariable): boolean {
  return SYSTEM_GLOBALS.has(variable.name);
}

/** Narrows a Select value to the supported variable vocabulary. */
function isValueType(value: string | null): value is WorkflowVariableValueType {
  return (
    value !== null &&
    WORKFLOW_VARIABLE_VALUE_TYPES.includes(value as WorkflowVariableValueType)
  );
}

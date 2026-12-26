import {
  operatorSupportsType,
  invalidComparisonField,
  findVariable,
  conditionOperatorNeedsValue,
  type WorkflowConditionCase,
} from "@ora/workflow-mock";
import { selectorToText, textToSelector } from "./workflow-selector-text";
import { Fragment, useId } from "react";
import { useTranslation } from "react-i18next";
import { IconPlus, IconTrash } from "@tabler/icons-react";
import type {
  WorkflowChoice,
  WorkflowConditionComparison,
  WorkflowConditionLogic,
  WorkflowVariableCatalogEntry,
} from "@ora/workflow-mock";
import {
  Button,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  cn,
} from "@ora/ui";
import { WorkflowVariableDisplay } from "./workflow-variable-display";
import { WorkflowVariableSelectGroups } from "./workflow-variable-list";
import { WorkflowPromptEditor } from "./workflow-prompt-editor";
import { WorkflowAddItemButton } from "./workflow-form-fields";

/** Edits one condition group shared by branch routing and Loop termination. */
export function WorkflowConditionRules({
  showValidation,
  conditions,
  logic,
  onChange,
  operators,
  variableCatalog,
  logicLabel,
  branchLabel,
  minimumConditions = 0,
  fixedRules,
}: {
  showValidation?: boolean;
  conditions: WorkflowConditionComparison[];
  logic: WorkflowConditionLogic;
  onChange: (group: {
    logic: WorkflowConditionLogic;
    conditions: WorkflowConditionComparison[];
  }) => void;
  operators: WorkflowChoice[];
  variableCatalog: WorkflowVariableCatalogEntry[];
  logicLabel: string;
  /** When set, drawn in the left rail like Dify's IF / ELIF label. */
  branchLabel?: string;
  minimumConditions?: number;
  fixedRules?: WorkflowConditionCase;
}) {
  const { t } = useTranslation();
  const id = useId();
  const logicOptions = [
    { value: "and", label: t("settings.workflow.condition.logicAnd") },
    { value: "or", label: t("settings.workflow.condition.logicOr") },
  ];
  function updateComparison(
    index: number,
    patch: Partial<WorkflowConditionComparison>,
  ): void {
    onChange({
      logic,
      conditions: conditions.map((item, candidate) =>
        candidate === index ? { ...item, ...patch } : item,
      ),
    });
  }
  function addComparison(): void {
    onChange({
      logic,
      conditions: [...conditions, { variableSelector: [], operator: "" }],
    });
  }
  function removeComparison(index: number): void {
    onChange({
      logic,
      conditions: conditions.filter((_, candidate) => candidate !== index),
    });
  }
  const showRail = branchLabel !== undefined || conditions.length > 1;
  return (
    <div
      className={cn(
        "grid min-w-0 items-stretch gap-x-2 gap-y-2 overflow-hidden",
        showRail ? "grid-cols-[2.25rem_minmax(0,1fr)]" : "grid-cols-1",
      )}
    >
      {conditions.map((comparison, comparisonIndex) => {
        const variableType = findVariable(
          variableCatalog,
          comparison.variableSelector,
        )?.valueType;
        const invalid = showValidation
          ? invalidComparisonField(comparison, variableCatalog, operators)
          : undefined;
        const errorId = invalid
          ? `${id}-rule-${comparisonIndex}-error`
          : undefined;
        const availableOperators = operators.filter(
          (operator) =>
            operatorSupportsType(operator.value, variableType) &&
            (!fixedRules ||
              fixedRules.conditions[comparisonIndex]?.value !== undefined ||
              !conditionOperatorNeedsValue(operator.value)),
        );
        const needsValue = conditionOperatorNeedsValue(comparison.operator);
        return (
          <Fragment key={comparisonIndex}>
            {comparisonIndex > 0 && showRail && (
              <>
                <div className="relative">
                  <span className="absolute inset-y-[-0.5rem] left-1/2 w-px -translate-x-1/2 bg-border" />
                </div>
                <div className="flex min-w-0 items-center">
                  <Select
                    value={logic}
                    onValueChange={(nextLogic) => {
                      if (nextLogic === "and" || nextLogic === "or") {
                        onChange({ logic: nextLogic, conditions });
                      }
                    }}
                  >
                    <SelectTrigger
                      size="sm"
                      aria-label={`${logicLabel} · ${comparisonIndex}`}
                      className="h-6 min-h-6 w-auto shrink-0 justify-center gap-0 rounded-[var(--wf-radius-chip)] border-[var(--wf-accent)]/35 bg-[var(--wf-accent-soft)] px-2 py-0 pr-2 text-[11px] font-semibold text-[var(--wf-accent)] shadow-none hover:border-[var(--wf-accent)]/55 dark:border-[var(--wf-accent)]/40 dark:bg-[var(--wf-accent-soft)] [&_svg]:hidden"
                    >
                      <span>{logic.toUpperCase()}</span>
                    </SelectTrigger>
                    <SelectContent
                      alignItemWithTrigger={false}
                      side="bottom"
                      align="start"
                      className="w-max min-w-52 max-w-[min(18rem,calc(100vw-2rem))]"
                    >
                      {logicOptions.map((option) => (
                        <SelectItem key={option.value} value={option.value}>
                          {option.value.toUpperCase()} · {option.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
              </>
            )}
            {showRail && (
              <div className="relative flex justify-center">
                {conditions.length > 1 && (
                  <span className="absolute inset-y-0 left-1/2 w-px -translate-x-1/2 bg-border" />
                )}
                {comparisonIndex === 0 && branchLabel !== undefined && (
                  <span className="relative z-10 mt-1.5 bg-background px-0.5 text-[11.5px] font-semibold leading-4 text-foreground">
                    {branchLabel}
                  </span>
                )}
              </div>
            )}
            <div className="min-w-0 overflow-hidden rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] transition-colors focus-within:border-[var(--wf-border-hover)]">
              <div className="flex min-w-0 items-center gap-1 px-1.5 py-1">
                <Select
                  value={selectorToText(comparison.variableSelector)}
                  onValueChange={(value) => {
                    if (value !== null) {
                      const nextType = variableCatalog.find(
                        (entry) => selectorToText(entry.selector) === value,
                      )?.valueType;
                      updateComparison(comparisonIndex, {
                        variableSelector: textToSelector(value),
                        ...(nextType !== variableType
                          ? { operator: "", value: undefined }
                          : {}),
                      });
                    }
                  }}
                >
                  <SelectTrigger
                    size="sm"
                    className="h-7 w-auto max-w-[min(100%,11.5rem)] min-w-0 shrink justify-start gap-1 overflow-hidden border-0 bg-transparent px-1.5 pr-1 text-[12px] shadow-none hover:bg-background/70 dark:bg-transparent dark:hover:bg-background/40 [&_[data-slot=select-value]]:flex-none [&_svg]:size-3"
                    aria-invalid={
                      showValidation ? invalid === "variable" : undefined
                    }
                    aria-describedby={
                      invalid === "variable" ? errorId : undefined
                    }
                    aria-label={t("settings.workflow.field.variable", {
                      index: comparisonIndex + 1,
                    })}
                  >
                    <VariableSelectValue
                      catalog={variableCatalog}
                      selector={comparison.variableSelector}
                      placeholder={t(
                        "settings.workflow.condition.variablePlaceholder",
                      )}
                    />
                  </SelectTrigger>
                  <SelectContent
                    alignItemWithTrigger={false}
                    align="start"
                    className="w-[min(18rem,calc(100vw-2rem))] min-w-0 max-w-[min(18rem,var(--available-width))]"
                  >
                    <WorkflowVariableSelectGroups
                      variables={variableCatalog}
                      globalVariablesLabel={t(
                        "settings.workflow.globalVariables",
                      )}
                    />
                  </SelectContent>
                </Select>
                <Select
                  key={selectorToText(comparison.variableSelector)}
                  value={comparison.operator}
                  onValueChange={(operator) => {
                    if (operator !== null) {
                      updateComparison(comparisonIndex, {
                        operator,
                        value: undefined,
                      });
                    }
                  }}
                >
                  <SelectTrigger
                    size="sm"
                    aria-invalid={
                      showValidation ? invalid === "operator" : undefined
                    }
                    aria-describedby={
                      invalid === "operator" ? errorId : undefined
                    }
                    aria-label={t("settings.workflow.field.operator", {
                      index: comparisonIndex + 1,
                    })}
                    className="h-7 w-fit max-w-[6.5rem] shrink-0 rounded-[var(--wf-radius-chip)] border-0 bg-transparent px-1.5 text-[12px] shadow-none hover:bg-background/70 dark:bg-transparent dark:hover:bg-background/40 [&_[data-slot=select-value]]:flex-none [&_svg]:size-3"
                  >
                    <LocalizedSelectValue
                      options={operators}
                      value={comparison.operator}
                      placeholder={t(
                        "settings.workflow.condition.operatorPlaceholder",
                      )}
                    />
                  </SelectTrigger>
                  <SelectContent
                    alignItemWithTrigger={false}
                    className="min-w-36 max-w-[min(18rem,var(--available-width))]"
                  >
                    {availableOperators.map((operator) => (
                      <SelectItem key={operator.value} value={operator.value}>
                        {operator.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  className="ml-auto size-7 shrink-0 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                  disabled={
                    !!fixedRules || conditions.length <= minimumConditions
                  }
                  aria-label={t("settings.workflow.condition.removeRule")}
                  onClick={() => removeComparison(comparisonIndex)}
                >
                  <IconTrash className="size-3.5" />
                </Button>
              </div>
              {needsValue && (
                <div
                  role="group"
                  aria-invalid={
                    showValidation ? invalid === "value" : undefined
                  }
                  aria-describedby={invalid === "value" ? errorId : undefined}
                  className="min-w-0 border-t border-[var(--wf-border-subtle)] bg-background/75 px-1.5 py-0.5 dark:bg-background/40"
                >
                  {variableType === "boolean" ? (
                    <Select
                      value={
                        comparison.value === undefined
                          ? ""
                          : String(comparison.value)
                      }
                      onValueChange={(value) => {
                        if (value === "true" || value === "false")
                          updateComparison(comparisonIndex, {
                            value: value === "true",
                          });
                      }}
                    >
                      <SelectTrigger
                        size="sm"
                        className="h-7 w-full min-w-0 border-0 bg-transparent px-1.5 text-[12.5px] shadow-none dark:bg-transparent"
                        aria-invalid={
                          showValidation ? invalid === "value" : undefined
                        }
                        aria-describedby={
                          invalid === "value" ? errorId : undefined
                        }
                        aria-label={t("settings.workflow.field.value", {
                          index: comparisonIndex + 1,
                        })}
                      >
                        <SelectValue
                          placeholder={t(
                            "settings.workflow.condition.valuePlaceholder",
                          )}
                        />
                      </SelectTrigger>
                      <SelectContent alignItemWithTrigger={false} align="start">
                        <SelectItem value="true">true</SelectItem>
                        <SelectItem value="false">false</SelectItem>
                      </SelectContent>
                    </Select>
                  ) : (
                    <WorkflowPromptEditor
                      showValidation={showValidation}
                      key={`${selectorToText(comparison.variableSelector)}-${comparison.operator}-${comparisonIndex}`}
                      compact
                      value={comparisonValueToText(comparison.value)}
                      variableCatalog={variableCatalog}
                      ariaLabel={t("settings.workflow.field.value", {
                        index: comparisonIndex + 1,
                      })}
                      insertVariableLabel={t(
                        "settings.workflow.field.insertVariable",
                      )}
                      placeholder={t(
                        "settings.workflow.condition.valuePlaceholder",
                      )}
                      onChange={(text) =>
                        updateComparison(comparisonIndex, {
                          value:
                            text.trim() === ""
                              ? undefined
                              : variableType === "string" ||
                                  variableType === "secret" ||
                                  text.includes("{{#")
                                ? text
                                : parseComparisonValue(text),
                        })
                      }
                    />
                  )}
                </div>
              )}
              {invalid && (
                <span id={errorId} className="sr-only">
                  {t("settings.workflow.debug.invalid", {
                    field: [
                      branchLabel,
                      t(`settings.workflow.field.${invalid}`, {
                        index: comparisonIndex + 1,
                      }),
                    ]
                      .filter(Boolean)
                      .join(" · "),
                  })}
                </span>
              )}
            </div>
          </Fragment>
        );
      })}
      {showRail && conditions.length === 0 && (
        <span className="pt-1.5 text-center text-[11.5px] font-semibold text-foreground">
          {branchLabel}
        </span>
      )}
      {showRail && conditions.length > 0 && <div />}
      <WorkflowAddItemButton
        className="w-fit px-3"
        disabled={!!fixedRules}
        onClick={addComparison}
      >
        <IconPlus className="size-3.5" />
        {t("settings.workflow.condition.addRule")}
      </WorkflowAddItemButton>
    </div>
  );
}

/** Renders the chosen variable with its node identity, or the selector text as a fallback. */
function VariableSelectValue({
  catalog,
  selector,
  placeholder,
}: {
  catalog: WorkflowVariableCatalogEntry[];
  selector: string[];
  placeholder: string;
}) {
  const { t } = useTranslation();
  const selectorText = selectorToText(selector);
  if (selectorText === "") {
    return <SelectValue placeholder={placeholder} />;
  }
  const variable = catalog.find(
    (candidate) => selectorToText(candidate.selector) === selectorText,
  );
  return (
    <SelectValue placeholder={placeholder}>
      {variable === undefined ? (
        selectorText
      ) : (
        <WorkflowVariableDisplay
          variable={variable}
          nodeName={
            variable.sourceNodeTitle ??
            (variable.scope === "global"
              ? t("settings.workflow.globalVariables")
              : variable.sourceNodeId)
          }
        />
      )}
    </SelectValue>
  );
}

/**
 * Renders the selected choice's localized label. Base UI's value element shows
 * the raw value, which equals the label for simple catalogs but not for
 * operator/operation choices, so the label must be resolved explicitly.
 */
export function LocalizedSelectValue({
  options,
  value,
  placeholder,
}: {
  options: WorkflowChoice[];
  value: string;
  placeholder?: string;
}) {
  if (value === "" && placeholder !== undefined) {
    return <SelectValue placeholder={placeholder} />;
  }
  return (
    <SelectValue placeholder={placeholder}>
      {(selected) =>
        options.find((option) => option.value === (selected ?? value))?.label ??
        String(selected ?? value)
      }
    </SelectValue>
  );
}

/** Coerces the comparison value's text form into a JSON-ish value for the backend. */
function parseComparisonValue(text: string): unknown {
  if (text.includes("{{#")) {
    return text;
  }
  const trimmed = text.trim();
  if (trimmed === "true") {
    return true;
  }
  if (trimmed === "false") {
    return false;
  }
  if (trimmed !== "" && Number.isFinite(Number(trimmed))) {
    return Number(trimmed);
  }
  return text;
}

/** Renders a comparison value back into its editable text form. */
function comparisonValueToText(value: unknown): string {
  if (value === undefined || value === null) {
    return "";
  }
  return typeof value === "string" ? value : JSON.stringify(value);
}

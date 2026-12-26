import { useState } from "react";
import {
  IconAlignLeft,
  IconBraces,
  IconCheckbox,
  IconEdit,
  IconFile,
  IconFiles,
  IconForms,
  IconGripVertical,
  IconHash,
  IconList,
  IconPlus,
  IconTrash,
  IconVariable,
} from "@tabler/icons-react";
import { useTranslation } from "react-i18next";
import {
  Button,
  Checkbox,
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Input,
  Label,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Textarea,
} from "@ora/ui";
import {
  formatWorkflowVariableValue,
  isWorkflowJsonFieldValueType,
  parseWorkflowVariableValueText,
  resolveWorkflowInputFieldType,
  resolveWorkflowInputVariableValueType,
  WORKFLOW_INPUT_FIELD_TYPES,
  WORKFLOW_JSON_FIELD_VALUE_TYPES,
  type WorkflowInputFieldType,
  workflowInputFieldValueType,
  type WorkflowInputVariable,
  workflowVariableValueExample,
  type WorkflowVariableValueType,
} from "@ora/workflow-mock";
import {
  WORKFLOW_FIELD_ERROR_CLASS,
  WORKFLOW_FIELD_HELPER_CLASS,
  WorkflowAddItemButton,
} from "./workflow-form-fields";

interface WorkflowStartVariablesProps {
  variables: WorkflowInputVariable[];
  onChange: (variables: WorkflowInputVariable[]) => void;
}

interface VariableDialogState {
  index: number | null;
  variable: WorkflowInputVariable;
}

/** Renders Start inputs as a compact field list and delegates edits to a focused dialog. */
export function WorkflowStartVariables({
  variables,
  onChange,
}: WorkflowStartVariablesProps) {
  const { t } = useTranslation();
  const [dialog, setDialog] = useState<VariableDialogState | null>(null);

  function openNewVariable(): void {
    setDialog({
      index: null,
      variable: {
        name: "",
        fieldType: "text-input",
        valueType: "string",
        required: false,
      },
    });
  }

  function saveVariable(variable: WorkflowInputVariable): void {
    if (dialog === null) return;
    if (dialog.index === null) {
      onChange([...variables, variable]);
    } else {
      onChange(
        variables.map((candidate, index) =>
          index === dialog.index ? variable : candidate,
        ),
      );
    }
    setDialog(null);
  }

  return (
    <>
      <section className="space-y-2.5">
        <div className="flex items-center justify-between gap-2">
          <h4 className="text-[12px] font-semibold text-foreground">
            {t("settings.workflow.section.inputVariables")}
          </h4>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label={t("settings.workflow.start.addVariable")}
            onClick={openNewVariable}
          >
            <IconPlus className="size-4" />
          </Button>
        </div>
        {variables.length === 0 ? (
          <button
            type="button"
            className="w-full rounded-[var(--wf-radius-control)] border border-dashed border-[var(--wf-border-control)] bg-[var(--wf-surface-inset)] px-3 py-4 text-center text-xs text-muted-foreground transition-colors hover:border-[var(--wf-border-hover)] hover:text-foreground"
            onClick={openNewVariable}
          >
            {t("settings.workflow.start.emptyVariables")}
          </button>
        ) : (
          <div className="space-y-1.5">
            {variables.map((variable, index) => (
              <div
                key={`${variable.name}:${index}`}
                className="group flex min-w-0 items-center gap-2 rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-card)] px-2.5 py-2 shadow-xs transition-colors hover:border-[var(--wf-border-hover)]"
              >
                <IconGripVertical className="size-3.5 shrink-0 text-muted-foreground/55" />
                <IconVariable className="size-4 shrink-0 text-[var(--wf-accent)]" />
                <div className="min-w-0 flex-1">
                  <div className="flex min-w-0 items-baseline gap-1">
                    <code className="truncate text-[12.5px] font-semibold text-foreground">
                      {variable.name}
                    </code>
                    {variable.displayName && (
                      <span className="truncate text-[11.5px] text-muted-foreground">
                        · {variable.displayName}
                      </span>
                    )}
                  </div>
                  <p className="truncate text-[11px] text-muted-foreground">
                    {t(
                      `settings.workflow.start.fieldTypes.${resolveWorkflowInputFieldType(
                        variable,
                      )}`,
                    )}
                    {variable.maxLength !== undefined &&
                      ` · ${t("settings.workflow.start.maxLengthSummary", {
                        count: variable.maxLength,
                      })}`}
                    {" · "}
                    {variable.value === undefined
                      ? t("settings.workflow.start.configureAfterDeploy")
                      : formatWorkflowVariableValue(
                          variable.value,
                          variable.valueType,
                        )}
                  </p>
                </div>
                <StartFieldTypeIcon
                  fieldType={resolveWorkflowInputFieldType(variable)}
                  className="size-3.5 shrink-0 text-muted-foreground"
                />
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  className="shrink-0 text-muted-foreground"
                  aria-label={t("settings.workflow.start.editVariable", {
                    name: variable.name,
                  })}
                  onClick={() => setDialog({ index, variable })}
                >
                  <IconEdit className="size-3.5" />
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  className="shrink-0 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                  aria-label={t("settings.workflow.start.deleteVariable", {
                    name: variable.name,
                  })}
                  onClick={() =>
                    onChange(
                      variables.filter(
                        (_, candidateIndex) => candidateIndex !== index,
                      ),
                    )
                  }
                >
                  <IconTrash className="size-3.5" />
                </Button>
              </div>
            ))}
          </div>
        )}
      </section>

      {dialog !== null && (
        <WorkflowStartVariableDialog
          key={`${dialog.index ?? "new"}:${dialog.variable.name}`}
          state={dialog}
          existingNames={variables
            .filter((_, index) => index !== dialog.index)
            .map((variable) => variable.name)}
          onCancel={() => setDialog(null)}
          onSave={saveVariable}
        />
      )}
    </>
  );
}

/** Owns a temporary typed value so cancelling never mutates the graph. */
function WorkflowStartVariableDialog({
  state,
  existingNames,
  onCancel,
  onSave,
}: {
  state: VariableDialogState;
  existingNames: string[];
  onCancel: () => void;
  onSave: (variable: WorkflowInputVariable) => void;
}) {
  const { t } = useTranslation();
  const [name, setName] = useState(state.variable.name);
  const [displayName, setDisplayName] = useState(
    state.variable.displayName ?? "",
  );
  const [fieldType, setFieldType] = useState<WorkflowInputFieldType>(() =>
    resolveWorkflowInputFieldType(state.variable),
  );
  // The declared pool type is dialog state, not a derived value: reopening a variable must
  // keep compatible declarations (for example a legacy `array[string]` Start input) instead
  // of collapsing them to the control default.
  const [valueType, setValueType] = useState<WorkflowVariableValueType>(() =>
    resolveWorkflowInputVariableValueType(state.variable),
  );
  const [required, setRequired] = useState(state.variable.required ?? false);
  const [options, setOptions] = useState<string[]>(
    state.variable.options ?? [],
  );
  const [maxLengthText, setMaxLengthText] = useState(
    state.variable.maxLength?.toString() ?? "",
  );
  const [valueText, setValueText] = useState(
    formatWorkflowVariableValue(
      state.variable.value,
      resolveWorkflowInputVariableValueType(state.variable),
    ),
  );
  const [attemptedSave, setAttemptedSave] = useState(false);
  const trimmedName = name.trim();
  const parsedValue = parseWorkflowVariableValueText(valueText, valueType);
  const supportsMaxLength =
    fieldType === "text-input" || fieldType === "paragraph";
  const usesMultilineValue =
    fieldType === "paragraph" ||
    fieldType === "file-list" ||
    fieldType === "json";
  const selectOptions = options.map((option) => option.trim());
  const optionsInvalid =
    fieldType === "select" &&
    (selectOptions.length === 0 ||
      selectOptions.some((option) => option === "") ||
      new Set(selectOptions).size !== selectOptions.length);
  const selectedValueInvalid =
    fieldType === "select" &&
    parsedValue.valid &&
    parsedValue.value !== undefined &&
    !selectOptions.includes(String(parsedValue.value));
  const parsedMaxLength = Number(maxLengthText);
  const maxLengthInvalid =
    supportsMaxLength &&
    maxLengthText !== "" &&
    (!/^\d+$/.test(maxLengthText) || parsedMaxLength < 1);
  const valueExceedsMaxLength =
    supportsMaxLength &&
    !maxLengthInvalid &&
    maxLengthText !== "" &&
    parsedValue.valid &&
    typeof parsedValue.value === "string" &&
    Array.from(parsedValue.value).length > parsedMaxLength;
  const nameInvalid =
    trimmedName === "" ||
    trimmedName.includes(".") ||
    existingNames.includes(trimmedName);
  const canSave =
    !nameInvalid &&
    parsedValue.valid &&
    !maxLengthInvalid &&
    !valueExceedsMaxLength &&
    !optionsInvalid &&
    !selectedValueInvalid;

  return (
    <Dialog open onOpenChange={(open) => !open && onCancel()}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>
            {state.index === null
              ? t("settings.workflow.start.createVariableTitle")
              : t("settings.workflow.start.editVariableTitle")}
          </DialogTitle>
        </DialogHeader>
        <div className="space-y-4 py-2">
          <div className="space-y-1.5">
            <Label
              htmlFor="workflow-start-variable-type"
              className="text-[12.5px] font-medium"
            >
              {t("settings.workflow.start.fieldType")}
            </Label>
            <Select
              value={fieldType}
              onValueChange={(candidate) => {
                if (
                  candidate === null ||
                  !isWorkflowInputFieldType(candidate)
                ) {
                  return;
                }
                setFieldType(candidate);
                setValueText("");
                // Switching controls re-declares the pool type because the new control may not
                // produce the previous declaration.
                setValueType(workflowInputFieldValueType(candidate));
                if (candidate !== "select") setOptions([]);
              }}
            >
              <SelectTrigger
                id="workflow-start-variable-type"
                className="h-8 w-full"
              >
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {WORKFLOW_INPUT_FIELD_TYPES.map((candidate) => (
                  <SelectItem key={candidate} value={candidate}>
                    <span className="flex w-full items-center justify-between gap-4">
                      <span className="flex items-center gap-2">
                        <StartFieldTypeIcon
                          fieldType={candidate}
                          className="size-4 text-muted-foreground"
                        />
                        {t(`settings.workflow.start.fieldTypes.${candidate}`)}
                      </span>
                      <code className="text-[11px] text-muted-foreground">
                        {workflowInputFieldValueType(candidate)}
                      </code>
                    </span>
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          {fieldType === "json" && (
            <div className="space-y-1.5">
              <Label
                htmlFor="workflow-start-variable-value-type"
                className="text-[12.5px] font-medium"
              >
                {t("settings.workflow.start.valueType")}
              </Label>
              <Select
                value={valueType}
                onValueChange={(candidate) => {
                  if (
                    candidate !== null &&
                    isWorkflowJsonFieldValueType(candidate)
                  ) {
                    setValueType(candidate);
                  }
                }}
              >
                <SelectTrigger
                  id="workflow-start-variable-value-type"
                  className="h-8 w-full"
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {WORKFLOW_JSON_FIELD_VALUE_TYPES.map((candidate) => (
                    <SelectItem key={candidate} value={candidate}>
                      <code className="text-[11px]">{candidate}</code>
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <p className={WORKFLOW_FIELD_HELPER_CLASS}>
                {t("settings.workflow.start.valueTypeHint")}
              </p>
            </div>
          )}
          <div className="space-y-1.5">
            <Label
              htmlFor="workflow-start-variable-name"
              className="text-[12.5px] font-medium"
            >
              {t("settings.workflow.start.variableName")}
            </Label>
            <Input
              id="workflow-start-variable-name"
              className="h-8"
              value={name}
              aria-invalid={attemptedSave && nameInvalid}
              placeholder={t(
                "settings.workflow.field.inputVariableNamePlaceholder",
              )}
              onChange={(event) => setName(event.target.value)}
            />
            {attemptedSave && nameInvalid && (
              <p className={WORKFLOW_FIELD_ERROR_CLASS} role="status">
                {t("settings.workflow.start.variableNameInvalid")}
              </p>
            )}
          </div>
          <div className="space-y-1.5">
            <Label
              htmlFor="workflow-start-variable-display-name"
              className="text-[12.5px] font-medium"
            >
              {t("settings.workflow.start.displayName")}
              <span className="ml-1 font-normal text-muted-foreground">
                {t("settings.workflow.start.optional")}
              </span>
            </Label>
            <Input
              id="workflow-start-variable-display-name"
              className="h-8"
              value={displayName}
              placeholder={t("settings.workflow.start.displayNamePlaceholder")}
              onChange={(event) => setDisplayName(event.target.value)}
            />
          </div>
          {supportsMaxLength && (
            <div className="space-y-1.5">
              <Label
                htmlFor="workflow-start-variable-max-length"
                className="text-[12.5px] font-medium"
              >
                {t("settings.workflow.start.maxLength")}
                <span className="ml-1 font-normal text-muted-foreground">
                  {t("settings.workflow.start.optional")}
                </span>
              </Label>
              <Input
                id="workflow-start-variable-max-length"
                className="h-8 tabular-nums"
                type="number"
                min={1}
                step={1}
                value={maxLengthText}
                aria-invalid={attemptedSave && maxLengthInvalid}
                placeholder={t("settings.workflow.start.maxLengthPlaceholder")}
                onChange={(event) => setMaxLengthText(event.target.value)}
              />
              {attemptedSave && maxLengthInvalid && (
                <p className={WORKFLOW_FIELD_ERROR_CLASS} role="status">
                  {t("settings.workflow.start.maxLengthInvalid")}
                </p>
              )}
            </div>
          )}
          {fieldType === "select" && (
            <div className="space-y-2">
              <Label className="text-[12.5px] font-medium">
                {t("settings.workflow.start.options")}
              </Label>
              {options.map((option, index) => (
                <div key={index} className="flex items-center gap-2">
                  <Input
                    className="h-8"
                    value={option}
                    aria-label={t("settings.workflow.start.option", {
                      index: index + 1,
                    })}
                    onChange={(event) =>
                      setOptions((current) =>
                        current.map((candidate, candidateIndex) =>
                          candidateIndex === index
                            ? event.target.value
                            : candidate,
                        ),
                      )
                    }
                  />
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                    aria-label={t("settings.workflow.start.deleteOption", {
                      index: index + 1,
                    })}
                    onClick={() =>
                      setOptions((current) =>
                        current.filter(
                          (_, candidateIndex) => candidateIndex !== index,
                        ),
                      )
                    }
                  >
                    <IconTrash className="size-3.5" />
                  </Button>
                </div>
              ))}
              <WorkflowAddItemButton
                onClick={() => setOptions((current) => [...current, ""])}
              >
                <IconPlus className="size-3.5" />
                {t("settings.workflow.start.addOption")}
              </WorkflowAddItemButton>
              {attemptedSave && optionsInvalid && (
                <p className={WORKFLOW_FIELD_ERROR_CLASS} role="status">
                  {t("settings.workflow.start.optionsInvalid")}
                </p>
              )}
            </div>
          )}
          <div className="space-y-1.5">
            <Label
              htmlFor="workflow-start-variable-value"
              className="text-[12.5px] font-medium"
            >
              {t("settings.workflow.start.initialValue")}
              <span className="ml-1 font-normal text-muted-foreground">
                {t("settings.workflow.start.optional")}
              </span>
            </Label>
            {fieldType === "checkbox" ? (
              <label className="flex h-8 items-center gap-2 rounded-[var(--wf-radius-control)] border border-foreground/18 bg-background px-2.5 text-[13px] dark:border-white/15 dark:bg-input/30">
                <Checkbox
                  checked={valueText === "true"}
                  onCheckedChange={(checked) =>
                    setValueText(checked === true ? "true" : "false")
                  }
                />
                {valueText === "true"
                  ? t("settings.workflow.start.checked")
                  : t("settings.workflow.start.unchecked")}
              </label>
            ) : usesMultilineValue ? (
              <Textarea
                id="workflow-start-variable-value"
                className="min-h-20"
                value={valueText}
                aria-invalid={
                  attemptedSave && (!parsedValue.valid || valueExceedsMaxLength)
                }
                placeholder={workflowVariableValueExample(valueType)}
                onChange={(event) => setValueText(event.target.value)}
              />
            ) : fieldType === "select" ? (
              <Select
                value={valueText || null}
                onValueChange={(value) => setValueText(value ?? "")}
              >
                <SelectTrigger
                  id="workflow-start-variable-value"
                  className="h-8 w-full"
                >
                  <SelectValue
                    placeholder={t("settings.workflow.start.noInitialValue")}
                  />
                </SelectTrigger>
                <SelectContent>
                  {selectOptions.filter(Boolean).map((option) => (
                    <SelectItem key={option} value={option}>
                      {option}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            ) : (
              <Input
                id="workflow-start-variable-value"
                className="h-8"
                type={fieldType === "number" ? "number" : "text"}
                value={valueText}
                aria-invalid={
                  attemptedSave && (!parsedValue.valid || valueExceedsMaxLength)
                }
                placeholder={workflowVariableValueExample(valueType)}
                onChange={(event) => setValueText(event.target.value)}
              />
            )}
            {attemptedSave && !parsedValue.valid && (
              <p className={WORKFLOW_FIELD_ERROR_CLASS} role="status">
                {t("settings.workflow.variableValueInvalid", {
                  type: valueType,
                })}
              </p>
            )}
            {attemptedSave && selectedValueInvalid && (
              <p className={WORKFLOW_FIELD_ERROR_CLASS} role="status">
                {t("settings.workflow.start.initialOptionInvalid")}
              </p>
            )}
            {attemptedSave && valueExceedsMaxLength && (
              <p className={WORKFLOW_FIELD_ERROR_CLASS} role="status">
                {t("settings.workflow.start.valueTooLong", {
                  count: parsedMaxLength,
                })}
              </p>
            )}
            <p className={WORKFLOW_FIELD_HELPER_CLASS}>
              {t("settings.workflow.start.initialValueHint")}
            </p>
          </div>
          <label className="flex items-center gap-2 text-[13px] font-medium">
            <Checkbox
              checked={required}
              onCheckedChange={(checked) => setRequired(checked === true)}
            />
            {t("settings.workflow.start.required")}
          </label>
        </div>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onCancel}>
            {t("common.cancel")}
          </Button>
          <Button
            type="button"
            onClick={() => {
              setAttemptedSave(true);
              if (!canSave || !parsedValue.valid) return;
              onSave({
                name: trimmedName,
                ...(displayName.trim() === ""
                  ? {}
                  : { displayName: displayName.trim() }),
                valueType,
                fieldType,
                required,
                ...(fieldType === "select" ? { options: selectOptions } : {}),
                ...(supportsMaxLength && maxLengthText !== ""
                  ? { maxLength: parsedMaxLength }
                  : {}),
                ...(parsedValue.value === undefined
                  ? {}
                  : { value: parsedValue.value }),
              });
            }}
          >
            {t("common.save")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** Narrows the select's string value to a supported Start form control. */
function isWorkflowInputFieldType(
  value: string,
): value is WorkflowInputFieldType {
  return WORKFLOW_INPUT_FIELD_TYPES.includes(value as WorkflowInputFieldType);
}

/** Gives each Start form control a stable visual identity in lists and selectors. */
function StartFieldTypeIcon({
  fieldType,
  className,
}: {
  fieldType: WorkflowInputFieldType;
  className?: string;
}) {
  switch (fieldType) {
    case "text-input":
      return <IconForms className={className} />;
    case "paragraph":
      return <IconAlignLeft className={className} />;
    case "select":
      return <IconList className={className} />;
    case "number":
      return <IconHash className={className} />;
    case "checkbox":
      return <IconCheckbox className={className} />;
    case "file":
      return <IconFile className={className} />;
    case "file-list":
      return <IconFiles className={className} />;
    case "json":
      return <IconBraces className={className} />;
  }
}

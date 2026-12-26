import { useId, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { IconPlus, IconTrash } from "@tabler/icons-react";
import type {
  WorkflowNodeData,
  WorkflowScriptConfig,
  WorkflowScriptRuntime,
  WorkflowVariableCatalogEntry,
  WorkflowVariableValueType,
} from "@ora/workflow-mock";
import {
  Button,
  Checkbox,
  Input,
  Label,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Textarea,
} from "@ora/ui";
import type { Node } from "@xyflow/react";
import { selectorToText, textToSelector } from "./workflow-selector-text";
import { WorkflowVariableSelectGroups } from "./workflow-variable-list";
import {
  ScriptDryRunPanel,
  type ScriptDryRunWorkspaceOption,
} from "./script-dry-run-panel";
import {
  InspectorField,
  WORKFLOW_FIELD_HELPER_CLASS,
  WorkflowAddItemButton,
  WorkflowFailureRouteSwitch,
  WorkflowNodeSection,
} from "./workflow-form-fields";

const SCRIPT_RUNTIMES: { value: WorkflowScriptRuntime; label: string }[] = [
  { value: "python", label: "Python" },
  { value: "javascript", label: "JavaScript (Node.js)" },
  { value: "bash", label: "Bash" },
  { value: "powershell", label: "PowerShell" },
];

const SCRIPT_OUTPUT_TYPES: WorkflowVariableValueType[] = [
  "string",
  "number",
  "integer",
  "boolean",
  "object",
  "any",
  "array[string]",
  "array[number]",
  "array[object]",
  "array[any]",
];

const DEFAULT_SNIPPETS: Record<WorkflowScriptRuntime, string> = {
  python: 'def main(inputs):\n    return {"result": str(inputs)}\n',
  javascript:
    "async function main(inputs) {\n  return { result: JSON.stringify(inputs) };\n}\n",
  bash: 'echo "running bash"\nprintf \'{"result":"ok"}\' > "$ORA_OUTPUT_FILE"\n',
  powershell:
    "Write-Output 'running powershell'\n'{\"result\":\"ok\"}' | Set-Content -Encoding UTF8 $env:ORA_OUTPUT_FILE\n",
};

function defaultScriptConfig(): WorkflowScriptConfig {
  return {
    runtime: "python",
    source: { kind: "inline", code: DEFAULT_SNIPPETS.python },
    inputs: [],
    outputs: [{ name: "result", valueType: "string" }],
    timeoutMs: 60_000,
    retry: { enabled: false, maxRetries: 2, initialDelaySeconds: 5 },
  };
}

interface ScriptNodeDetailsProps {
  node: Node<WorkflowNodeData, "workflow">;
  header: ReactNode;
  workflowOrigin?: string;
  onUpdate: (node: Node<WorkflowNodeData, "workflow">) => void;
  variableCatalog: WorkflowVariableCatalogEntry[];
  workflowId?: string;
  workspaces?: readonly ScriptDryRunWorkspaceOption[];
}

/** Dify-style configuration inspector for a `script` workflow node. */
export function ScriptNodeDetails({
  node,
  header,
  workflowOrigin,
  onUpdate,
  variableCatalog,
  workflowId,
  workspaces,
}: ScriptNodeDetailsProps) {
  const { t } = useTranslation();
  const fieldId = useId();
  const config = node.data.scriptConfig ?? defaultScriptConfig();
  const env = config.env ?? {};
  const retry = config.retry ?? {
    enabled: false,
    maxRetries: 2,
    initialDelaySeconds: 5,
  };
  const persistedArgsText =
    config.source.kind === "workspaceFile"
      ? (config.source.args ?? []).join(" ")
      : "";
  const persistedTimeoutText = String(config.timeoutMs ?? 60_000);
  const argsDraftKey = `${node.id}:${persistedArgsText}`;
  const timeoutDraftKey = `${node.id}:${persistedTimeoutText}`;
  const [argsDraft, setArgsDraft] = useState<{
    key: string;
    value: string;
  } | null>(null);
  const [timeoutDraft, setTimeoutDraft] = useState<{
    key: string;
    value: string;
  } | null>(null);
  const displayedArgs =
    argsDraft?.key === argsDraftKey ? argsDraft.value : persistedArgsText;
  const displayedTimeout =
    timeoutDraft?.key === timeoutDraftKey
      ? timeoutDraft.value
      : persistedTimeoutText;

  function patchConfig(next: WorkflowScriptConfig) {
    onUpdate({
      ...node,
      data: {
        ...node.data,
        scriptConfig: next,
      },
    });
  }

  function handleRuntimeChange(runtime: WorkflowScriptRuntime) {
    const nextSource =
      config.source.kind === "inline" &&
      Object.values(DEFAULT_SNIPPETS).includes(config.source.code)
        ? { kind: "inline" as const, code: DEFAULT_SNIPPETS[runtime] }
        : config.source;
    patchConfig({ ...config, runtime, source: nextSource });
  }

  return (
    <>
      {header}
      <div className="min-h-0 min-w-0 flex-1 space-y-5 overflow-x-hidden overflow-y-auto px-4 py-4">
        <WorkflowNodeSection
          title={t("settings.workflow.section.scriptSource")}
        >
          <div className="grid grid-cols-2 gap-2.5">
            <InspectorField
              label={t("settings.workflow.script.runtime")}
              htmlFor={`${fieldId}-runtime`}
            >
              <Select
                value={config.runtime}
                onValueChange={(value) =>
                  handleRuntimeChange(value as WorkflowScriptRuntime)
                }
              >
                <SelectTrigger id={`${fieldId}-runtime`} className="h-8 w-full">
                  <SelectValue>
                    {
                      SCRIPT_RUNTIMES.find(
                        (item) => item.value === config.runtime,
                      )?.label
                    }
                  </SelectValue>
                </SelectTrigger>
                <SelectContent>
                  {SCRIPT_RUNTIMES.map((item) => (
                    <SelectItem key={item.value} value={item.value}>
                      {item.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </InspectorField>

            <InspectorField
              label={t("settings.workflow.script.sourceKind")}
              htmlFor={`${fieldId}-source`}
            >
              <Select
                value={config.source.kind}
                onValueChange={(kind) => {
                  if (kind === "workspaceFile") {
                    patchConfig({
                      ...config,
                      source: { kind: "workspaceFile", path: "", args: [] },
                    });
                  } else {
                    patchConfig({
                      ...config,
                      source: {
                        kind: "inline",
                        code: DEFAULT_SNIPPETS[config.runtime],
                      },
                    });
                  }
                }}
              >
                <SelectTrigger id={`${fieldId}-source`} className="h-8 w-full">
                  <SelectValue>
                    {t(
                      config.source.kind === "inline"
                        ? "settings.workflow.script.sourceInline"
                        : "settings.workflow.script.sourceWorkspaceFile",
                    )}
                  </SelectValue>
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="inline">
                    {t("settings.workflow.script.sourceInline")}
                  </SelectItem>
                  <SelectItem value="workspaceFile">
                    {t("settings.workflow.script.sourceWorkspaceFile")}
                  </SelectItem>
                </SelectContent>
              </Select>
            </InspectorField>
          </div>

          {config.runtime === "bash" && (
            <p className={WORKFLOW_FIELD_HELPER_CLASS}>
              {t("settings.workflow.script.bashHostHint")}
            </p>
          )}
          {config.source.kind === "inline" ? (
            <InspectorField
              label={t("settings.workflow.script.code")}
              htmlFor={`${fieldId}-code`}
            >
              <Textarea
                id={`${fieldId}-code`}
                value={config.source.code}
                onChange={(event) =>
                  patchConfig({
                    ...config,
                    source: { kind: "inline", code: event.target.value },
                  })
                }
                rows={10}
                spellCheck={false}
                className="font-mono text-[12.5px] leading-5"
              />
            </InspectorField>
          ) : (
            <div className="space-y-3">
              <InspectorField
                label={t("settings.workflow.script.filePath")}
                htmlFor={`${fieldId}-path`}
              >
                <Input
                  id={`${fieldId}-path`}
                  value={config.source.path}
                  placeholder="scripts/transform.py"
                  onChange={(event) =>
                    patchConfig({
                      ...config,
                      source: {
                        kind: "workspaceFile",
                        path: event.target.value,
                        args:
                          config.source.kind === "workspaceFile"
                            ? (config.source.args ?? [])
                            : [],
                      },
                    })
                  }
                  className="h-8 font-mono text-[12.5px]"
                />
              </InspectorField>
              <InspectorField
                label={t("settings.workflow.script.fileArgs")}
                htmlFor={`${fieldId}-args`}
              >
                <Input
                  id={`${fieldId}-args`}
                  value={displayedArgs}
                  placeholder="--strict --format json"
                  onChange={(event) => {
                    const raw = event.target.value;
                    const trimmed = raw.trim();
                    const args = trimmed === "" ? [] : trimmed.split(/\s+/);
                    const nextPersisted = args.join(" ");
                    setArgsDraft({
                      key: `${node.id}:${nextPersisted}`,
                      value: raw,
                    });
                    patchConfig({
                      ...config,
                      source: {
                        kind: "workspaceFile",
                        path:
                          config.source.kind === "workspaceFile"
                            ? config.source.path
                            : "",
                        args,
                      },
                    });
                  }}
                  onBlur={() => setArgsDraft(null)}
                  className="h-8 font-mono text-[12.5px]"
                />
              </InspectorField>
            </div>
          )}
        </WorkflowNodeSection>

        <WorkflowNodeSection title={t("settings.workflow.section.scriptIo")}>
          {/* Input variable mappings */}
          <div className="space-y-2">
            <Label className="text-[12.5px] font-medium text-foreground/90">
              {t("settings.workflow.script.inputs")}
            </Label>
            {config.inputs.map((binding, index) => (
              <div key={index} className="flex items-center gap-1.5">
                <Input
                  value={binding.name}
                  placeholder="name"
                  onChange={(event) => {
                    const nextInputs = config.inputs.map((item, idx) =>
                      idx === index
                        ? { ...item, name: event.target.value }
                        : item,
                    );
                    patchConfig({ ...config, inputs: nextInputs });
                  }}
                  className="h-8 w-28 font-mono text-[12.5px]"
                />
                <Select
                  value={selectorToText(binding.variableSelector)}
                  onValueChange={(value) => {
                    if (value == null) return;
                    const nextInputs = config.inputs.map((item, idx) =>
                      idx === index
                        ? { ...item, variableSelector: textToSelector(value) }
                        : item,
                    );
                    patchConfig({ ...config, inputs: nextInputs });
                  }}
                >
                  <SelectTrigger className="h-8 min-w-0 flex-1">
                    <SelectValue
                      placeholder={t("settings.workflow.script.selectVariable")}
                    />
                  </SelectTrigger>
                  <SelectContent
                    align="start"
                    className="w-[min(18rem,calc(100vw-2rem))] min-w-0"
                  >
                    <WorkflowVariableSelectGroups
                      variables={variableCatalog}
                      globalVariablesLabel={t(
                        "settings.workflow.globalVariables",
                      )}
                    />
                  </SelectContent>
                </Select>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  className="shrink-0 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                  aria-label={t("settings.workflow.script.removeItem")}
                  onClick={() =>
                    patchConfig({
                      ...config,
                      inputs: config.inputs.filter((_, idx) => idx !== index),
                    })
                  }
                >
                  <IconTrash className="size-3.5" />
                </Button>
              </div>
            ))}
            <WorkflowAddItemButton
              onClick={() =>
                patchConfig({
                  ...config,
                  inputs: [
                    ...config.inputs,
                    {
                      name: `arg_${config.inputs.length + 1}`,
                      variableSelector: [],
                    },
                  ],
                })
              }
            >
              <IconPlus className="size-3.5" />
              {t("settings.workflow.script.addInput")}
            </WorkflowAddItemButton>
          </div>

          {/* Declared JSON output variables */}
          <div className="space-y-2">
            <Label className="text-[12.5px] font-medium text-foreground/90">
              {t("settings.workflow.script.outputs")}
            </Label>
            {config.outputs.map((field, index) => (
              <div key={index} className="flex items-center gap-1.5">
                <Input
                  value={field.name}
                  placeholder="field"
                  onChange={(event) => {
                    const nextOutputs = config.outputs.map((item, idx) =>
                      idx === index
                        ? { ...item, name: event.target.value }
                        : item,
                    );
                    patchConfig({ ...config, outputs: nextOutputs });
                  }}
                  className="h-8 min-w-0 flex-1 font-mono text-[12.5px]"
                />
                <Select
                  value={field.valueType}
                  onValueChange={(value) => {
                    const nextOutputs = config.outputs.map((item, idx) =>
                      idx === index
                        ? {
                            ...item,
                            valueType: value as WorkflowVariableValueType,
                          }
                        : item,
                    );
                    patchConfig({ ...config, outputs: nextOutputs });
                  }}
                >
                  <SelectTrigger className="h-8 w-32 shrink-0 font-mono text-[12px]">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {SCRIPT_OUTPUT_TYPES.map((valueType) => (
                      <SelectItem key={valueType} value={valueType}>
                        {valueType}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  className="shrink-0 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                  aria-label={t("settings.workflow.script.removeItem")}
                  onClick={() =>
                    patchConfig({
                      ...config,
                      outputs: config.outputs.filter((_, idx) => idx !== index),
                    })
                  }
                >
                  <IconTrash className="size-3.5" />
                </Button>
              </div>
            ))}
            <WorkflowAddItemButton
              onClick={() =>
                patchConfig({
                  ...config,
                  outputs: [
                    ...config.outputs,
                    {
                      name: `out_${config.outputs.length + 1}`,
                      valueType: "string",
                    },
                  ],
                })
              }
            >
              <IconPlus className="size-3.5" />
              {t("settings.workflow.script.addOutput")}
            </WorkflowAddItemButton>
          </div>
        </WorkflowNodeSection>

        <WorkflowNodeSection
          title={t("settings.workflow.section.scriptRuntime")}
        >
          <fieldset className="min-w-0 space-y-2">
            <legend className="text-[12.5px] font-medium text-foreground/90">
              {t("settings.workflow.script.env")}
            </legend>
            {workflowOrigin !== "local" && (
              <p className={WORKFLOW_FIELD_HELPER_CLASS}>
                {t("settings.workflow.script.externalEnvNotice")}
              </p>
            )}
            {Object.entries(env).map(([key, value]) => (
              <div key={key} className="flex items-center gap-1.5">
                <Input
                  aria-label={t("settings.workflow.script.envName")}
                  defaultValue={key}
                  onBlur={(event) => {
                    const nextKey = event.currentTarget.value;
                    if (nextKey === key) {
                      event.currentTarget.value = key;
                      return;
                    }
                    if (
                      !nextKey ||
                      nextKey.includes("=") ||
                      nextKey.includes("\0") ||
                      Object.hasOwn(env, nextKey)
                    ) {
                      event.currentTarget.value = key;
                      return;
                    }
                    patchConfig({
                      ...config,
                      env: Object.fromEntries(
                        Object.entries(env).map(([name, entry]) => [
                          name === key ? nextKey : name,
                          entry,
                        ]),
                      ),
                    });
                  }}
                  className="h-8 w-28 font-mono text-[12px]"
                />
                <Input
                  aria-label={t("settings.workflow.script.envValue", { key })}
                  value={value}
                  onChange={(event) =>
                    patchConfig({
                      ...config,
                      env: { ...env, [key]: event.target.value },
                    })
                  }
                  className="h-8 min-w-0 flex-1 font-mono text-[12px]"
                />
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  className="shrink-0 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                  aria-label={t("settings.workflow.script.removeEnv", { key })}
                  onClick={() => {
                    const remaining = { ...env };
                    delete remaining[key];
                    patchConfig({ ...config, env: remaining });
                  }}
                >
                  <IconTrash className="size-3.5" />
                </Button>
              </div>
            ))}
            <WorkflowAddItemButton
              onClick={() => {
                let index = 1;
                while (Object.hasOwn(env, "ENV_VAR_" + index)) index += 1;
                patchConfig({
                  ...config,
                  env: { ...env, ["ENV_VAR_" + index]: "" },
                });
              }}
            >
              <IconPlus className="size-3.5" />
              {t("settings.workflow.script.addEnv")}
            </WorkflowAddItemButton>
          </fieldset>

          {/* Timeout & Working directory */}
          <div className="grid grid-cols-2 gap-2.5">
            <InspectorField
              label={t("settings.workflow.script.timeoutMs")}
              htmlFor={`${fieldId}-timeout`}
            >
              <Input
                id={`${fieldId}-timeout`}
                type="number"
                min={1000}
                max={3600000}
                step={1000}
                value={displayedTimeout}
                onChange={(event) => {
                  const raw = event.target.value;
                  const parsed = Number(raw);
                  if (
                    Number.isFinite(parsed) &&
                    parsed >= 1000 &&
                    parsed <= 3_600_000
                  ) {
                    const rounded = Math.round(parsed);
                    setTimeoutDraft({
                      key: `${node.id}:${rounded}`,
                      value: raw,
                    });
                    patchConfig({ ...config, timeoutMs: rounded });
                  } else {
                    setTimeoutDraft({ key: timeoutDraftKey, value: raw });
                  }
                }}
                onBlur={() => {
                  const parsed = Number(displayedTimeout);
                  const clamped = Number.isFinite(parsed)
                    ? Math.max(1000, Math.min(3_600_000, Math.round(parsed)))
                    : 60_000;
                  setTimeoutDraft(null);
                  if (clamped !== config.timeoutMs) {
                    patchConfig({ ...config, timeoutMs: clamped });
                  }
                }}
                className="h-8 tabular-nums"
              />
            </InspectorField>
            <InspectorField
              label={t("settings.workflow.script.workingDir")}
              htmlFor={`${fieldId}-working-dir`}
            >
              <Input
                id={`${fieldId}-working-dir`}
                value={config.workingDir ?? ""}
                placeholder="."
                onChange={(event) =>
                  patchConfig({
                    ...config,
                    workingDir: event.target.value.trim() || undefined,
                  })
                }
                className="h-8 font-mono text-[12.5px]"
              />
            </InspectorField>
          </div>

          <WorkflowFailureRouteSwitch
            id={`${fieldId}-failure-route`}
            label={t("settings.workflow.field.failureRoute")}
            checked={node.data.failureStrategy === "failBranch"}
            onCheckedChange={(enabled) =>
              onUpdate({
                ...node,
                data: {
                  ...node.data,
                  failureStrategy: enabled ? "failBranch" : undefined,
                },
              })
            }
          />

          {/* Automatic retry */}
          <div className="space-y-2.5 rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] p-3">
            <div className="flex items-center gap-2">
              <Checkbox
                id={`${fieldId}-retry-enabled`}
                checked={retry.enabled}
                onCheckedChange={(checked) =>
                  patchConfig({
                    ...config,
                    retry: { ...retry, enabled: checked === true },
                  })
                }
              />
              <Label
                htmlFor={`${fieldId}-retry-enabled`}
                className="cursor-pointer text-[12.5px] font-medium text-foreground/90"
              >
                {t("settings.workflow.script.retryEnabled")}
              </Label>
            </div>

            {retry.enabled ? (
              <div className="grid grid-cols-2 gap-2.5 pt-0.5">
                <div className="space-y-1.5">
                  <Label
                    htmlFor={`${fieldId}-retry-max`}
                    className="text-[11.5px] text-muted-foreground"
                  >
                    {t("settings.workflow.script.retryMax")}
                  </Label>
                  <Input
                    id={`${fieldId}-retry-max`}
                    type="number"
                    min={0}
                    max={5}
                    value={retry.maxRetries}
                    onChange={(event) => {
                      const val = Math.max(
                        0,
                        Math.min(5, Number(event.target.value) || 0),
                      );
                      patchConfig({
                        ...config,
                        retry: { ...retry, maxRetries: val },
                      });
                    }}
                    className="h-7 bg-background text-[12.5px] tabular-nums"
                  />
                </div>
                <div className="space-y-1.5">
                  <Label
                    htmlFor={`${fieldId}-retry-delay`}
                    className="text-[11.5px] text-muted-foreground"
                  >
                    {t("settings.workflow.script.retryDelay")}
                  </Label>
                  <Input
                    id={`${fieldId}-retry-delay`}
                    type="number"
                    min={1}
                    max={300}
                    value={retry.initialDelaySeconds}
                    onChange={(event) => {
                      const val = Math.max(
                        1,
                        Math.min(300, Number(event.target.value) || 1),
                      );
                      patchConfig({
                        ...config,
                        retry: { ...retry, initialDelaySeconds: val },
                      });
                    }}
                    className="h-7 bg-background text-[12.5px] tabular-nums"
                  />
                </div>
              </div>
            ) : null}
          </div>
        </WorkflowNodeSection>

        {/* Single-node mock dry-run & output Schema sync */}
        <ScriptDryRunPanel
          key={JSON.stringify([workflowId, node.id])}
          workflowId={workflowId}
          config={config}
          workspaces={workspaces}
          onSyncOutputs={(outputs) => patchConfig({ ...config, outputs })}
        />
      </div>
    </>
  );
}

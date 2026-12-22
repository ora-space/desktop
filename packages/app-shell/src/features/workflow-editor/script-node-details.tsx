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
    <div className="min-h-0 min-w-0 flex-1 space-y-4 overflow-x-hidden overflow-y-auto p-4">
      {header}

      <div className="grid grid-cols-2 gap-2">
        <div className="space-y-1.5">
          <Label htmlFor={`${fieldId}-runtime`} className="text-xs font-medium">
            {t("settings.workflow.script.runtime")}
          </Label>
          <Select
            value={config.runtime}
            onValueChange={(value) =>
              handleRuntimeChange(value as WorkflowScriptRuntime)
            }
          >
            <SelectTrigger id={`${fieldId}-runtime`} className="h-8 text-xs">
              <SelectValue>
                {
                  SCRIPT_RUNTIMES.find((item) => item.value === config.runtime)
                    ?.label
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
        </div>

        <div className="space-y-1.5">
          <Label htmlFor={`${fieldId}-source`} className="text-xs font-medium">
            {t("settings.workflow.script.sourceKind")}
          </Label>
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
            <SelectTrigger id={`${fieldId}-source`} className="h-8 text-xs">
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
        </div>
      </div>

      {config.runtime === "bash" && (
        <p className="text-xs text-muted-foreground">
          {t("settings.workflow.script.bashHostHint")}
        </p>
      )}
      {config.source.kind === "inline" ? (
        <div className="space-y-1.5">
          <Label htmlFor={`${fieldId}-code`} className="text-xs font-medium">
            {t("settings.workflow.script.code")}
          </Label>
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
            className="font-mono text-xs leading-5"
          />
        </div>
      ) : (
        <div className="space-y-2">
          <div className="space-y-1.5">
            <Label htmlFor={`${fieldId}-path`} className="text-xs font-medium">
              {t("settings.workflow.script.filePath")}
            </Label>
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
              className="h-8 font-mono text-xs"
            />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor={`${fieldId}-args`} className="text-xs font-medium">
              {t("settings.workflow.script.fileArgs")}
            </Label>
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
              className="h-8 font-mono text-xs"
            />
          </div>
        </div>
      )}

      {/* Input variable mappings */}
      <div className="space-y-2">
        <div className="flex items-center justify-between">
          <Label className="text-xs font-medium">
            {t("settings.workflow.script.inputs")}
          </Label>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-6 px-2 text-xs"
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
            <IconPlus className="mr-1 size-3.5" />
            {t("settings.workflow.script.addInput")}
          </Button>
        </div>
        {config.inputs.map((binding, index) => (
          <div key={index} className="flex items-center gap-1.5">
            <Input
              value={binding.name}
              placeholder="name"
              onChange={(event) => {
                const nextInputs = config.inputs.map((item, idx) =>
                  idx === index ? { ...item, name: event.target.value } : item,
                );
                patchConfig({ ...config, inputs: nextInputs });
              }}
              className="h-8 w-28 font-mono text-xs"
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
              <SelectTrigger className="h-8 flex-1 text-xs">
                <SelectValue
                  placeholder={t("settings.workflow.script.selectVariable")}
                />
              </SelectTrigger>
              <SelectContent>
                <WorkflowVariableSelectGroups
                  variables={variableCatalog}
                  globalVariablesLabel={t("settings.workflow.globalVariables")}
                />
              </SelectContent>
            </Select>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="size-8 shrink-0"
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
      </div>

      {/* Declared JSON output variables */}
      <div className="space-y-2">
        <div className="flex items-center justify-between">
          <Label className="text-xs font-medium">
            {t("settings.workflow.script.outputs")}
          </Label>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-6 px-2 text-xs"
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
            <IconPlus className="mr-1 size-3.5" />
            {t("settings.workflow.script.addOutput")}
          </Button>
        </div>
        {config.outputs.map((field, index) => (
          <div key={index} className="flex items-center gap-1.5">
            <Input
              value={field.name}
              placeholder="field"
              onChange={(event) => {
                const nextOutputs = config.outputs.map((item, idx) =>
                  idx === index ? { ...item, name: event.target.value } : item,
                );
                patchConfig({ ...config, outputs: nextOutputs });
              }}
              className="h-8 flex-1 font-mono text-xs"
            />
            <Select
              value={field.valueType}
              onValueChange={(value) => {
                const nextOutputs = config.outputs.map((item, idx) =>
                  idx === index
                    ? { ...item, valueType: value as WorkflowVariableValueType }
                    : item,
                );
                patchConfig({ ...config, outputs: nextOutputs });
              }}
            >
              <SelectTrigger className="h-8 w-32 text-xs">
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
              size="icon"
              className="size-8 shrink-0"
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
      </div>

      <fieldset className="space-y-2">
        <legend className="text-xs font-medium">
          {t("settings.workflow.script.env")}
        </legend>
        {workflowOrigin !== "local" && (
          <p className="text-xs text-muted-foreground">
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
              className="h-8 w-28 font-mono text-xs"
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
              className="h-8 flex-1 font-mono text-xs"
            />
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="size-8 shrink-0"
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
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="h-6 px-2 text-xs"
          onClick={() => {
            let index = 1;
            while (Object.hasOwn(env, "ENV_VAR_" + index)) index += 1;
            patchConfig({
              ...config,
              env: { ...env, ["ENV_VAR_" + index]: "" },
            });
          }}
        >
          <IconPlus className="mr-1 size-3.5" />
          {t("settings.workflow.script.addEnv")}
        </Button>
      </fieldset>

      {/* Timeout & Working directory */}
      <div className="grid grid-cols-2 gap-2">
        <div className="space-y-1.5">
          <Label className="text-xs font-medium">
            {t("settings.workflow.script.timeoutMs")}
          </Label>
          <Input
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
                setTimeoutDraft({ key: `${node.id}:${rounded}`, value: raw });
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
            className="h-8 text-xs"
          />
        </div>
        <div className="space-y-1.5">
          <Label className="text-xs font-medium">
            {t("settings.workflow.script.workingDir")}
          </Label>
          <Input
            value={config.workingDir ?? ""}
            placeholder="."
            onChange={(event) =>
              patchConfig({
                ...config,
                workingDir: event.target.value.trim() || undefined,
              })
            }
            className="h-8 font-mono text-xs"
          />
        </div>
      </div>

      {/* Automatic retry */}
      <div className="space-y-2 rounded-md border border-border/60 p-2.5">
        <label className="flex items-center gap-2 text-xs">
          <input
            type="checkbox"
            checked={retry.enabled}
            onChange={(event) =>
              patchConfig({
                ...config,
                retry: { ...retry, enabled: event.target.checked },
              })
            }
          />
          <span>{t("settings.workflow.script.retryEnabled")}</span>
        </label>

        {retry.enabled ? (
          <div className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label className="text-[11px] text-muted-foreground">
                {t("settings.workflow.script.retryMax")}
              </Label>
              <Input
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
                className="h-7 text-xs"
              />
            </div>
            <div className="space-y-1">
              <Label className="text-[11px] text-muted-foreground">
                {t("settings.workflow.script.retryDelay")}
              </Label>
              <Input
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
                className="h-7 text-xs"
              />
            </div>
          </div>
        ) : null}
      </div>

      {/* Single-node mock dry-run & output Schema sync */}
      <ScriptDryRunPanel
        key={JSON.stringify([workflowId, node.id])}
        workflowId={workflowId}
        config={config}
        workspaces={workspaces}
        onSyncOutputs={(outputs) => patchConfig({ ...config, outputs })}
      />
    </div>
  );
}

import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { IconPlus, IconTrash } from "@tabler/icons-react";
import type {
  WorkflowScriptRuntime,
  WorkflowVariableCatalogEntry,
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
import { selectorToText, textToSelector } from "./workflow-selector-text";
import { WorkflowVariableSelectGroups } from "./workflow-variable-list";
import {
  InspectorField,
  WORKFLOW_FIELD_HELPER_CLASS,
  WorkflowAddItemButton,
} from "./workflow-form-fields";
import {
  DEFAULT_SCRIPT_RETRY,
  type EditableScriptConfig,
} from "./run-script-config-model";

const SCRIPT_RUNTIMES: { value: WorkflowScriptRuntime; label: string }[] = [
  { value: "python", label: "Python" },
  { value: "javascript", label: "JavaScript (Node.js)" },
  { value: "bash", label: "Bash" },
  { value: "powershell", label: "PowerShell" },
];

interface RunScriptConfigFieldsProps {
  config: EditableScriptConfig;
  variables: WorkflowVariableCatalogEntry[];
  onChange: (next: EditableScriptConfig) => void;
}

/** Editable form fields for the 7 whitelisted `scriptConfig` paths in run-in-place debugging. */
export function RunScriptConfigFields({
  config,
  variables,
  onChange,
}: RunScriptConfigFieldsProps) {
  const { t } = useTranslation();
  const fieldId = useId();
  const [argsDraft, setArgsDraft] = useState(
    config.source.kind === "workspaceFile"
      ? (config.source.args ?? []).join(" ")
      : "",
  );
  const [newEnvKey, setNewEnvKey] = useState("");
  const env = config.env ?? {};
  const retry = config.retry ?? DEFAULT_SCRIPT_RETRY;

  function patch(partial: Partial<EditableScriptConfig>) {
    onChange({ ...config, ...partial });
  }

  return (
    <div className="space-y-4">
      <div className="grid grid-cols-2 gap-2.5">
        {/* Runtime */}
        <InspectorField
          label={t("settings.workflow.script.runtime")}
          htmlFor="run-debug-script-runtime"
        >
          <Select
            value={config.runtime}
            onValueChange={(value) => {
              if (!value) return;
              patch({ runtime: value as WorkflowScriptRuntime });
            }}
          >
            <SelectTrigger id="run-debug-script-runtime" className="h-8 w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {SCRIPT_RUNTIMES.map((rt) => (
                <SelectItem key={rt.value} value={rt.value}>
                  {rt.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </InspectorField>

        {/* Source kind */}
        <InspectorField
          label={t("settings.workflow.script.sourceKind")}
          htmlFor="run-debug-script-source-kind"
        >
          <Select
            value={config.source.kind}
            onValueChange={(value) => {
              if (!value || value === config.source.kind) return;
              if (value === "inline") {
                setArgsDraft("");
                patch({ source: { kind: "inline", code: "" } });
              } else {
                setArgsDraft("");
                patch({
                  source: { kind: "workspaceFile", path: "", args: [] },
                });
              }
            }}
          >
            <SelectTrigger
              id="run-debug-script-source-kind"
              className="h-8 w-full"
            >
              <SelectValue />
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

      {/* Inline code OR workspaceFile path + args */}
      {config.source.kind === "inline" ? (
        <InspectorField
          label={t("settings.workflow.script.code")}
          htmlFor="run-debug-script-code"
        >
          <Textarea
            id="run-debug-script-code"
            value={config.source.code}
            onChange={(event) =>
              patch({
                source: { kind: "inline", code: event.target.value },
              })
            }
            className="min-h-[140px] font-mono text-[12.5px] leading-5"
            spellCheck={false}
          />
        </InspectorField>
      ) : (
        <div className="space-y-3">
          <InspectorField
            label={t("settings.workflow.script.filePath")}
            htmlFor="run-debug-script-file-path"
          >
            <Input
              id="run-debug-script-file-path"
              value={config.source.path}
              onChange={(event) =>
                patch({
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
              placeholder="scripts/process.py"
            />
          </InspectorField>
          <InspectorField
            label={t("settings.workflow.script.fileArgs")}
            htmlFor="run-debug-script-file-args"
          >
            <Input
              id="run-debug-script-file-args"
              value={argsDraft}
              onChange={(event) => {
                const raw = event.target.value;
                setArgsDraft(raw);
                const parsed = raw
                  .split(/\s+/)
                  .map((s) => s.trim())
                  .filter(Boolean);
                patch({
                  source: {
                    kind: "workspaceFile",
                    path:
                      config.source.kind === "workspaceFile"
                        ? config.source.path
                        : "",
                    args: parsed,
                  },
                });
              }}
              className="h-8 font-mono text-[12.5px]"
              placeholder="--verbose"
            />
          </InspectorField>
        </div>
      )}

      {/* Inputs */}
      <div className="space-y-2">
        <Label className="text-[12.5px] font-medium text-foreground/90">
          {t("settings.workflow.script.inputs")}
        </Label>
        {(config.inputs ?? []).map((input, idx) => (
          <div key={idx} className="flex items-center gap-1.5">
            <Input
              aria-label={`${t("settings.workflow.script.inputs")} ${idx + 1}`}
              value={input.name}
              onChange={(event) => {
                const next = [...(config.inputs ?? [])];
                next[idx] = { ...input, name: event.target.value };
                patch({ inputs: next });
              }}
              className="h-7 w-28 font-mono text-[12px]"
              placeholder="param"
            />
            <Select
              value={selectorToText(input.variableSelector)}
              onValueChange={(value) => {
                if (!value) return;
                const next = [...(config.inputs ?? [])];
                next[idx] = {
                  ...input,
                  variableSelector: textToSelector(value),
                };
                patch({ inputs: next });
              }}
            >
              <SelectTrigger
                size="sm"
                className="h-7 min-w-0 flex-1 text-[12px]"
              >
                <SelectValue
                  placeholder={t("settings.workflow.script.selectVariable")}
                />
              </SelectTrigger>
              <SelectContent
                align="start"
                className="w-[min(18rem,calc(100vw-2rem))] min-w-0"
              >
                <WorkflowVariableSelectGroups
                  variables={variables}
                  globalVariablesLabel={t("settings.workflow.globalVariables")}
                />
              </SelectContent>
            </Select>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              className="size-7 shrink-0 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
              aria-label={t("settings.workflow.script.removeItem")}
              onClick={() => {
                const next = (config.inputs ?? []).filter((_, i) => i !== idx);
                patch({ inputs: next });
              }}
            >
              <IconTrash className="size-3.5" />
            </Button>
          </div>
        ))}
        <WorkflowAddItemButton
          onClick={() =>
            patch({
              inputs: [
                ...(config.inputs ?? []),
                { name: "", variableSelector: [] },
              ],
            })
          }
        >
          <IconPlus className="size-3.5" />
          {t("settings.workflow.script.addInput")}
        </WorkflowAddItemButton>
      </div>

      {/* Working dir & Timeout */}
      <div className="grid grid-cols-2 gap-2.5">
        <InspectorField
          label={t("settings.workflow.script.workingDir")}
          htmlFor="run-debug-script-working-dir"
        >
          <Input
            id="run-debug-script-working-dir"
            value={config.workingDir ?? ""}
            onChange={(event) =>
              patch({ workingDir: event.target.value || undefined })
            }
            className="h-8 font-mono text-[12.5px]"
            placeholder="."
          />
        </InspectorField>
        <InspectorField
          label={t("settings.workflow.script.timeoutMs")}
          htmlFor="run-debug-script-timeout"
        >
          <Input
            id="run-debug-script-timeout"
            type="number"
            min={1000}
            max={3600000}
            value={config.timeoutMs ?? 60_000}
            onChange={(event) => {
              const parsed = Number(event.target.value);
              patch({ timeoutMs: Number.isNaN(parsed) ? 60_000 : parsed });
            }}
            className="h-8 font-mono text-[12.5px] tabular-nums"
          />
        </InspectorField>
      </div>

      {/* Retry */}
      <div className="space-y-2.5 rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] p-3">
        <div className="flex items-center gap-2">
          <Checkbox
            id={`${fieldId}-retry-enabled`}
            checked={retry.enabled}
            onCheckedChange={(checked) =>
              patch({ retry: { ...retry, enabled: checked === true } })
            }
          />
          <Label
            htmlFor={`${fieldId}-retry-enabled`}
            className="cursor-pointer text-[12.5px] font-medium text-foreground/90"
          >
            {t("settings.workflow.script.retryEnabled")}
          </Label>
        </div>
        {retry.enabled && (
          <div className="grid grid-cols-2 gap-2.5 pt-0.5">
            <div className="space-y-1.5">
              <Label
                htmlFor="run-debug-script-retry-max"
                className="text-[11.5px] text-muted-foreground"
              >
                {t("settings.workflow.script.retryMax")}
              </Label>
              <Input
                id="run-debug-script-retry-max"
                type="number"
                min={0}
                max={5}
                value={retry.maxRetries}
                onChange={(event) =>
                  patch({
                    retry: {
                      ...retry,
                      maxRetries: Number(event.target.value),
                    },
                  })
                }
                className="h-7 bg-background font-mono text-[12px] tabular-nums"
              />
            </div>
            <div className="space-y-1.5">
              <Label
                htmlFor="run-debug-script-retry-delay"
                className="text-[11.5px] text-muted-foreground"
              >
                {t("settings.workflow.script.retryDelay")}
              </Label>
              <Input
                id="run-debug-script-retry-delay"
                type="number"
                min={1}
                max={300}
                value={retry.initialDelaySeconds}
                onChange={(event) =>
                  patch({
                    retry: {
                      ...retry,
                      initialDelaySeconds: Number(event.target.value),
                    },
                  })
                }
                className="h-7 bg-background font-mono text-[12px] tabular-nums"
              />
            </div>
          </div>
        )}
      </div>

      {/* Environment variables with debug history persistence notice (ADR D1) */}
      <div className="space-y-2">
        <Label className="text-[12.5px] font-medium text-foreground/90">
          {t("settings.workflow.script.env")}
        </Label>
        <p className={WORKFLOW_FIELD_HELPER_CLASS}>
          {t("settings.workflow.script.debugEnvHistoryNotice")}
        </p>
        {Object.entries(env).map(([key, value]) => (
          <div key={key} className="flex items-center gap-1.5">
            <span className="w-28 truncate font-mono text-[12px] text-foreground/85">
              {key}
            </span>
            <Input
              aria-label={t("settings.workflow.script.envValue", { key })}
              value={value}
              onChange={(event) =>
                patch({ env: { ...env, [key]: event.target.value } })
              }
              className="h-7 min-w-0 flex-1 font-mono text-[12px]"
            />
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              className="size-7 shrink-0 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
              aria-label={t("settings.workflow.script.removeEnv", { key })}
              onClick={() => {
                const next = { ...env };
                delete next[key];
                patch({ env: next });
              }}
            >
              <IconTrash className="size-3.5" />
            </Button>
          </div>
        ))}
        <div className="flex items-center gap-1.5">
          <Input
            aria-label={t("settings.workflow.script.envName")}
            value={newEnvKey}
            onChange={(event) => setNewEnvKey(event.target.value)}
            className="h-7 min-w-0 flex-1 font-mono text-[12px]"
            placeholder="KEY"
          />
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-7 shrink-0 px-2.5 text-[12px]"
            onClick={() => {
              const key = newEnvKey.trim();
              if (
                !key ||
                key.includes("=") ||
                key.includes("\0") ||
                Object.hasOwn(env, key)
              ) {
                return;
              }
              patch({ env: { ...env, [key]: "" } });
              setNewEnvKey("");
            }}
          >
            {t("settings.workflow.script.addEnv")}
          </Button>
        </div>
      </div>
    </div>
  );
}

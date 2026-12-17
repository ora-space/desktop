import type {
  WorkflowScriptConfig,
  WorkflowScriptRuntime,
  WorkflowScriptSource,
  WorkflowVariableCatalogEntry,
} from "@ora/workflow-mock";
import { selectorToText } from "./workflow-selector-text";

export type EditableScriptConfig = Pick<
  WorkflowScriptConfig,
  "runtime" | "source" | "inputs" | "timeoutMs" | "workingDir" | "env" | "retry"
>;

export interface NormalizedScriptConfig {
  runtime: WorkflowScriptRuntime;
  source: WorkflowScriptSource;
  inputs: { name: string; variableSelector: string[] }[];
  workingDir: string | null;
  timeoutMs: number;
  retry: { enabled: boolean; maxRetries: number; initialDelaySeconds: number };
  env: Record<string, string>;
}

export const DEFAULT_SCRIPT_RETRY = {
  enabled: false,
  maxRetries: 2,
  initialDelaySeconds: 5,
};

const VALID_IDENTIFIER = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** Expands script defaults identically to the backend parser so unchanged defaults emit no patch. */
export function normalizeScriptConfig(
  config: EditableScriptConfig,
): NormalizedScriptConfig {
  const source: WorkflowScriptSource =
    config.source.kind === "inline"
      ? { kind: "inline", code: config.source.code }
      : {
          kind: "workspaceFile",
          path: config.source.path.trim(),
          args: config.source.args ?? [],
        };
  const trimmedWorkingDir = config.workingDir?.trim() ?? "";
  return {
    runtime: config.runtime,
    source,
    inputs: (config.inputs ?? []).map((entry) => ({
      name: entry.name.trim(),
      variableSelector: entry.variableSelector,
    })),
    workingDir: trimmedWorkingDir.length > 0 ? trimmedWorkingDir : null,
    timeoutMs: config.timeoutMs ?? 60_000,
    retry: {
      enabled: config.retry?.enabled ?? DEFAULT_SCRIPT_RETRY.enabled,
      maxRetries: config.retry?.maxRetries ?? DEFAULT_SCRIPT_RETRY.maxRetries,
      initialDelaySeconds:
        config.retry?.initialDelaySeconds ??
        DEFAULT_SCRIPT_RETRY.initialDelaySeconds,
    },
    env: config.env ?? {},
  };
}

/** Validates editable script fields and returns the first failing field label, if any. */
export function invalidScriptField(
  config: EditableScriptConfig,
  variables: WorkflowVariableCatalogEntry[],
  t: (key: string) => string,
): string | undefined {
  if (config.source.kind === "inline") {
    if (!config.source.code.trim()) {
      return t("settings.workflow.script.code");
    }
  } else {
    const path = config.source.path.trim();
    if (!path || path.startsWith("/") || path.startsWith("\\")) {
      return t("settings.workflow.script.filePath");
    }
  }

  const seenInputs = new Set<string>();
  const availableSelectors = new Set(
    variables.map((entry) => selectorToText(entry.selector)),
  );
  for (const input of config.inputs ?? []) {
    const name = input.name.trim();
    if (!VALID_IDENTIFIER.test(name) || seenInputs.has(name)) {
      return t("settings.workflow.script.inputs");
    }
    seenInputs.add(name);
    if (
      input.variableSelector.length === 0 ||
      (availableSelectors.size > 0 &&
        !availableSelectors.has(selectorToText(input.variableSelector)))
    ) {
      return t("settings.workflow.script.inputs");
    }
  }

  const timeoutMs = config.timeoutMs ?? 60_000;
  if (
    !Number.isInteger(timeoutMs) ||
    timeoutMs < 1_000 ||
    timeoutMs > 3_600_000
  ) {
    return t("settings.workflow.script.timeoutMs");
  }

  const workingDir = config.workingDir?.trim() ?? "";
  if (
    workingDir.length > 0 &&
    (workingDir.startsWith("/") ||
      workingDir.startsWith("\\") ||
      workingDir.split(/[\\/]/).includes(".."))
  ) {
    return t("settings.workflow.script.workingDir");
  }

  const retry = config.retry ?? DEFAULT_SCRIPT_RETRY;
  if (
    !Number.isInteger(retry.maxRetries) ||
    retry.maxRetries < 0 ||
    retry.maxRetries > 5
  ) {
    return t("settings.workflow.script.retryMax");
  }
  if (
    !Number.isInteger(retry.initialDelaySeconds) ||
    retry.initialDelaySeconds < 1 ||
    retry.initialDelaySeconds > 300
  ) {
    return t("settings.workflow.script.retryDelay");
  }

  for (const key of Object.keys(config.env ?? {})) {
    if (!key || key.includes("=") || key.includes("\0")) {
      return t("settings.workflow.script.env");
    }
  }

  return undefined;
}

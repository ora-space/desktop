import { useLocalModelPreview, type Preview } from "../local-model-preview";
import { followsRunner } from "../../../state/data/workflow-executor";
import {
  localSkillNameForReference,
  resolveWorkflowSkill,
  unresolvedWorkflowSkillLabel,
  workflowSkillLabel,
  workflowSkillNameAndSource,
} from "../workflow-skill-reference";
import { useTranslation } from "react-i18next";
import { OverflowText } from "../../../components/overflow-text";
import { type WorkflowChoice, type WorkflowNodeData } from "@ora/workflow-mock";
import { WorkflowSkillStatusBadge } from "../workflow-skill-status-badge";
import {
  conditionBranchesSummary,
  createWorkflowSummaryLabels,
  junctionFailureStrategyLabel,
  junctionWaitStrategyLabel,
  type WorkflowSummaryLabels,
} from "../../workflow-node-chrome";
import { useAgents } from "../../../state/hooks/use-agents";
import { useSkills } from "../../../state/hooks/use-skills";
import {
  useInstalledPlugins,
  usePluginSourceName,
} from "../../../state/hooks/use-installed-plugins";
import { normalizeWorkflowAgentConfig } from "@ora/workflow-mock";

/** A summarized value; a Skill keeps its parts so its status badge survives a truncated name. */
interface NodeParameterValue {
  label: string;
  parts?: WorkflowChoice["parts"];
}

interface NodeParameter {
  label: string;
  values: NodeParameterValue[];
  /** Stacks label above value when entries are long prompts or multi-line blocks. */
  stacked?: boolean;
}

/** Displays the persisted node configuration without introducing card-level editing controls. */
export function WorkflowNodeParameterSummary({
  data,
}: {
  data: WorkflowNodeData;
}) {
  const { i18n, t } = useTranslation();
  const agentsQuery = useAgents();
  const skillsQuery = useSkills();
  const pluginsQuery = useInstalledPlugins();
  const pluginSourceName = usePluginSourceName();
  // Roles remain name-based; Skill references resolve through the shared catalog rules.
  const agentNameById = new Map(
    (agentsQuery.data ?? []).map((agent) => [agent.name, agent.name]),
  );
  // A version preview hands over the stored graph, where a disabled binding may lack a `skillId`.
  const { skills } = normalizeWorkflowAgentConfig(data.agentConfig ?? null);
  const skillNameById = new Map(
    skills.map((binding) => {
      const resolved = resolveWorkflowSkill(
        binding.skillId,
        skillsQuery.data ?? [],
        skillsQuery.retiredSkillIds,
      );
      if (resolved.status === "missing" || resolved.status === "ambiguous") {
        return [
          binding.skillId,
          unresolvedWorkflowSkillLabel(
            binding.skillId,
            resolved.status,
            t,
            localSkillNameForReference(
              binding.skillId,
              skillsQuery.retiredSkillIds,
              skillsQuery.localSkillNamesForExport,
            ),
          ),
        ];
      }
      return [
        binding.skillId,
        workflowSkillLabel(resolved.skill, pluginSourceName, t),
      ];
    }),
  );
  const mcpNameById = new Map(
    (pluginsQuery.data ?? [])
      .filter((plugin) => plugin.kind === "mcp")
      .map((plugin) => [plugin.id, plugin.displayName]),
  );
  const locale =
    i18n.resolvedLanguage === "en-US" ? ("en-US" as const) : ("zh-CN" as const);
  const labels = createWorkflowSummaryLabels(locale);
  const preview = useLocalModelPreview();
  const parameters = configuredParameters(
    preview,
    data,
    t,
    agentNameById,
    skillNameById,
    mcpNameById,
    labels,
    locale,
  );

  if (parameters.length === 0) {
    if (data.kind === "output" || data.kind === "subflow") {
      return (
        <p className="rounded-[var(--wf-radius-control)] border border-dashed border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/60 px-2.5 py-1.5 text-[11px] leading-4 text-muted-foreground">
          {data.kind === "subflow"
            ? t("settings.workflow.subflow.hint")
            : t("settings.workflow.selectNodeHint")}
        </p>
      );
    }
    return null;
  }

  return (
    <dl
      aria-label={t("settings.workflow.nodeParameters")}
      className="space-y-1.5"
    >
      {parameters.map((parameter) => {
        const inlineRow =
          !parameter.stacked &&
          parameter.values.length === 1 &&
          parameter.values[0]?.parts === undefined;
        if (inlineRow) {
          const single = parameter.values[0]!;
          return (
            <div
              key={parameter.label}
              className="flex min-h-[28px] min-w-0 items-center justify-between gap-2 rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-2.5 py-1.5"
            >
              <dt className="shrink-0 text-[11px] font-medium text-muted-foreground">
                {parameter.label}
              </dt>
              <dd className="m-0 min-w-0 flex-1 text-right text-[11.5px] leading-4 font-medium text-foreground/90">
                <OverflowText text={single.label} lines={1} />
              </dd>
            </div>
          );
        }
        return (
          <div key={parameter.label} className="min-w-0 space-y-1">
            <dt className="px-0.5 text-[11px] font-medium text-muted-foreground">
              {parameter.label}
            </dt>
            <div className="space-y-1">
              {parameter.values.map((value) => {
                const parts = value.parts;
                return (
                  <dd
                    key={`${parameter.label}:${value.label}`}
                    className="m-0 min-h-[28px] rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-2.5 py-1.5 text-[11.5px] leading-4 text-foreground/90"
                  >
                    {parts === undefined ? (
                      <OverflowText text={value.label} lines={2} />
                    ) : (
                      <span className="flex min-w-0 items-start gap-1.5">
                        <OverflowText
                          text={workflowSkillNameAndSource(value)}
                          lines={2}
                          className="min-w-0 flex-1"
                        />
                        {parts.status !== undefined && (
                          <WorkflowSkillStatusBadge status={parts.status} />
                        )}
                      </span>
                    )}
                  </dd>
                );
              })}
            </div>
          </div>
        );
      })}
    </dl>
  );
}

/** Extracts only populated execution fields so cards summarize the saved configuration compactly. */
function configuredParameters(
  preview: Preview,
  data: WorkflowNodeData,
  t: (key: string, options?: Record<string, unknown>) => string,
  agentNameById: ReadonlyMap<string, string>,
  skillNameById: ReadonlyMap<string, Pick<WorkflowChoice, "label" | "parts">>,
  mcpNameById: ReadonlyMap<string, string>,
  labels: WorkflowSummaryLabels,
  locale: "zh-CN" | "en-US",
): NodeParameter[] {
  const parameters: NodeParameter[] = [];
  if (data.kind === "script" && data.scriptConfig != null) {
    const config = data.scriptConfig;
    const sourceLabel =
      config.source.kind === "workspaceFile"
        ? config.source.path || "-"
        : locale === "zh-CN"
          ? "内联脚本"
          : "Inline script";
    parameters.push({
      label: locale === "zh-CN" ? "运行环境" : "Runtime",
      values: [{ label: `${config.runtime} · ${sourceLabel}` }],
    });
    if (config.outputs.length > 0) {
      parameters.push({
        label: locale === "zh-CN" ? "输出变量" : "Outputs",
        values: [
          {
            label: config.outputs
              .map((field) => `${field.name}: ${field.valueType}`)
              .join(", "),
          },
        ],
      });
    }
    return parameters;
  }
  if (data.kind === "agent" && data.agentConfig != null) {
    const config = normalizeWorkflowAgentConfig(data.agentConfig);
    const enabledSkills = config.skills
      .filter((skill) => skill.enabled)
      .map(
        (skill): Pick<WorkflowChoice, "label" | "parts"> =>
          skillNameById.get(skill.skillId) ?? { label: skill.skillId },
      )
      .slice(0, 3)
      .map((choice) => ({ label: choice.label, parts: choice.parts }));
    const enabledMcps = config.mcps
      .filter((mcp) => mcp.enabled)
      .slice(0, 3)
      .map((mcp) => ({ label: mcpNameById.get(mcp.mcpId) ?? mcp.mcpId }));
    if (config.roleId.trim() !== "") {
      parameters.push({
        label: t("settings.workflow.field.role"),
        values: [{ label: agentNameById.get(config.roleId) ?? config.roleId }],
      });
    }
    parameters.push({
      label: t("settings.workflow.field.agentModel"),
      values: [
        {
          label:
            preview(config.executor)?.label ??
            (followsRunner(config.executor)
              ? t("settings.workflow.automaticModel")
              : `${config.executor.agentCli || "—"} · ${config.executor.modelId || "—"}`),
        },
      ],
    });
    if (enabledSkills.length > 0) {
      parameters.push({
        label: t("settings.workflow.field.skills"),
        values: enabledSkills,
        stacked: true,
      });
    }
    if (enabledMcps.length > 0) {
      parameters.push({
        label: t("settings.workflow.field.mcps"),
        values: enabledMcps,
        stacked: true,
      });
    }
    return parameters;
  }
  if (data.kind === "condition") {
    appendParameter(
      parameters,
      t("settings.workflow.field.condition"),
      conditionBranchesSummary(data, labels, locale) ?? undefined,
    );
    return parameters;
  }
  if (data.kind === "tool") {
    appendParameter(parameters, t("settings.workflow.field.tool"), data.tool);
    if (data.operation !== undefined && data.operation !== "") {
      appendParameter(
        parameters,
        t("settings.workflow.field.operation"),
        labels.operationLabel(data.operation),
      );
    }
    if ((data.toolParameters ?? []).length > 0) {
      appendParameter(
        parameters,
        t("settings.workflow.section.parameters"),
        data.toolParameters!.map(
          (parameter) => `${parameter.key} = ${parameter.value}`,
        ),
      );
    }
    return parameters;
  }

  if (data.kind === "start") {
    appendParameter(
      parameters,
      t("settings.workflow.field.initialPrompt"),
      data.input,
      true,
    );
    return parameters;
  }
  if (data.kind === "junction") {
    appendParameter(
      parameters,
      t("settings.workflow.field.waitStrategy"),
      junctionWaitStrategyLabel(data.waitStrategy, t),
    );
    appendParameter(
      parameters,
      t("settings.workflow.field.failureStrategy"),
      junctionFailureStrategyLabel(
        data.failureStrategy === "failBranch"
          ? undefined
          : data.failureStrategy,
        t,
      ),
    );
    return parameters;
  }
  if (data.kind === "loop") {
    appendParameter(
      parameters,
      t("settings.workflow.field.maxIterations"),
      data.loopConfig?.maxIterations?.toString(),
    );
    const carriedVariable = Array.isArray(data.loopConfig?.variables)
      ? data.loopConfig.variables[0]
      : undefined;
    appendParameter(
      parameters,
      t("settings.workflow.field.loopInitialValue"),
      carriedVariable?.initial?.kind === "constant"
        ? String(carriedVariable.initial.value ?? "")
        : Array.isArray(carriedVariable?.initial?.selector)
          ? carriedVariable.initial.selector.join(".")
          : undefined,
    );
    return parameters;
  }
  if (data.kind === "iteration") {
    const config = data.iterationConfig;
    if (config === undefined) {
      return parameters;
    }
    appendParameter(
      parameters,
      t("settings.workflow.field.iterationIterator"),
      config.iteratorSelector.join("."),
    );
    appendParameter(
      parameters,
      t("settings.workflow.field.iterationCollect"),
      config.collectSelector.join("."),
    );
    appendParameter(
      parameters,
      t("settings.workflow.field.iterationErrorStrategy"),
      config.errorStrategy === "continue"
        ? t("settings.workflow.iteration.continueStrategy")
        : t("settings.workflow.iteration.failStrategy"),
    );
    appendParameter(
      parameters,
      t("settings.workflow.field.maxIterations"),
      config.maxIterations.toString(),
    );
    return parameters;
  }
  if (data.kind === "aggregator") {
    const selectors = (data.aggregatorConfig?.variables ?? []).map((selector) =>
      selector.join("."),
    );
    if (selectors.length > 0) {
      parameters.push({
        label: t("settings.workflow.field.aggregation"),
        values: selectors.map((selector) => ({ label: selector })),
      });
    }
    return parameters;
  }
  if (data.kind === "output") {
    const bindings = (data.outputs ?? [])
      .map((binding) => {
        const name = binding.name?.trim() ?? "";
        const target = binding.variableSelector.join(".");
        if (name === "" && target === "") return "";
        return target !== "" ? `${name || "—"} ← ${target}` : name;
      })
      .filter((entry) => entry !== "");
    if (bindings.length > 0) {
      parameters.push({
        label: t("settings.workflow.field.outputBindings"),
        values: bindings.slice(0, 3).map((label) => ({ label })),
        stacked: true,
      });
    }
    return parameters;
  }
  if (data.kind === "subflow") {
    return parameters;
  }

  appendParameter(
    parameters,
    t("settings.workflow.field.approvalPrompt"),
    data.instruction,
    true,
  );
  return parameters;
}

/** Keeps absent and whitespace-only values out of the summary so empty defaults do not add visual noise. */
function appendParameter(
  parameters: NodeParameter[],
  label: string,
  value: string | string[] | undefined,
  stacked = false,
): void {
  const values = Array.isArray(value) ? value : [value];
  const populated = values
    .map((entry) => entry?.trim())
    .filter((entry): entry is string => entry !== undefined && entry !== "");
  if (populated.length > 0) {
    parameters.push({
      label,
      values: populated.map((value) => ({ label: value })),
      ...(stacked ? { stacked: true } : {}),
    });
  }
}

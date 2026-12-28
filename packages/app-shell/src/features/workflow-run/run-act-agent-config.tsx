import {
  localSkillNameForReference,
  resolveWorkflowSkill,
  unresolvedWorkflowSkillLabel,
  workflowSkillLabel,
  workflowSkillNameAndSource,
} from "../workflow-editor/workflow-skill-reference";
import { useTranslation } from "react-i18next";
import { cn } from "@ora/ui";
import type { WorkflowAgentConfig } from "@ora/workflow-runtime";
import {
  WORKFLOW_WAIT_MINUTES,
  normalizeWorkflowAgentConfig,
} from "@ora/workflow-mock";
import { IconRobot } from "@tabler/icons-react";
import { PluginLogoMark } from "../settings/plugin-logo";
import { useAgentCatalog } from "../../state/hooks/use-agent-catalog";
import { useAgents } from "../../state/hooks/use-agents";
import {
  useInstalledPlugins,
  usePluginSourceName,
} from "../../state/hooks/use-installed-plugins";
import { useSkills } from "../../state/hooks/use-skills";
import {
  formatAgentExecutorLabel,
  resolveAgentRetryDisplay,
} from "./agent-config-display";
import { RunBriefPopover } from "./run-brief-popover";
import { RunSelectableText, RunTextBlock } from "./run-text";
import { WorkflowSkillStatusBadge } from "../workflow-editor/workflow-skill-status-badge";

const STATIC_FIELD_CLASS =
  "rounded-lg border border-border/70 bg-muted/25 px-3 py-2 text-xs text-foreground/90";

interface RunActAgentConfigProps {
  config: WorkflowAgentConfig;
  unbound?: boolean;
}

/**
 * Read-only Agent contract for the run inspector — settings field parity without
 * editable controls. Role, enabled skills, and enabled MCP bindings each open a
 * brief popover (catalog label/description, or a quiet “no description” tip when
 * empty). The prompt is shown in full, selectable and copyable.
 * Retry always shows the policy the engine applies, including the implicit default.
 */
export function RunActAgentConfig({
  config: rawConfig,
  unbound,
}: RunActAgentConfigProps) {
  const config = normalizeWorkflowAgentConfig(rawConfig);
  const { t } = useTranslation();
  const agentCatalog = useAgentCatalog();
  const agentsQuery = useAgents();
  const skillsQuery = useSkills();
  const pluginsQuery = useInstalledPlugins();
  const pluginSourceName = usePluginSourceName();
  const mcpById = new Map(
    (pluginsQuery.data ?? [])
      .filter((plugin) => plugin.kind === "mcp")
      .map((plugin) => [plugin.id, plugin]),
  );
  // Roles remain name-based; Skills resolve catalog identities and legacy references separately.
  const agentByName = new Map(
    (agentsQuery.data ?? []).map((agent) => [agent.name, agent]),
  );
  const roleId = config.roleId ?? "";
  const role = roleId ? agentByName.get(roleId) : undefined;
  const roleLabel = role?.name ?? roleId;
  const roleDescription = role?.description?.trim() ?? "";
  const modelLabel =
    !unbound && config.executor
      ? formatAgentExecutorLabel(config.executor, agentCatalog)
      : "—";
  const enabledSkills = (config.skills ?? []).filter((skill) => skill.enabled);
  const enabledMcps = (config.mcps ?? []).filter((mcp) => mcp.enabled);
  const agentLogo =
    !unbound && config.executor
      ? agentCatalog.find(
          (agent) => agent.agentRef === config.executor.agentCli,
        )?.logo
      : undefined;
  const prompt = config.prompt ?? "";
  const retry = resolveAgentRetryDisplay(config);
  const retryText =
    retry.kind === "interactive"
      ? t("workflowRun.inspector.retryInteractive")
      : retry.kind === "disabled"
        ? t("workflowRun.inspector.retryDisabled")
        : retry.kind === "noRetries"
          ? t("workflowRun.inspector.retryNone")
          : t(
              retry.source === "default"
                ? "workflowRun.inspector.retryDefault"
                : "workflowRun.inspector.retryConfigured",
              {
                count: retry.maxRetries,
                seconds: retry.initialDelaySeconds,
              },
            );

  return (
    <>
      <div className="space-y-1">
        <p className="text-[11px] text-muted-foreground">
          {t("settings.workflow.field.agentModel")}
        </p>
        <div
          data-selectable
          className="flex min-w-0 items-center gap-2 rounded-lg border border-border/70 bg-muted/25 px-3 py-2"
        >
          <PluginLogoMark
            logo={agentLogo}
            fallback={IconRobot}
            className="size-3.5 shrink-0 object-contain"
          />
          <span className="min-w-0 truncate font-mono text-[11px] text-foreground/90">
            {modelLabel}
          </span>
        </div>
      </div>

      <RunTextBlock
        label={t("settings.workflow.field.prompt")}
        text={prompt}
        className={cn(STATIC_FIELD_CLASS, "max-h-64 leading-5")}
      />

      <div className="space-y-1">
        <p className="text-[11px] text-muted-foreground">
          {t("settings.workflow.field.role")}
        </p>
        <RunBriefPopover
          title={roleLabel}
          body={
            roleDescription === ""
              ? t("workflowRun.inspector.catalogNoDescription")
              : roleDescription
          }
          openLabel={t("workflowRun.inspector.roleOpen", { name: roleLabel })}
        >
          <span className="line-clamp-2 text-xs leading-4">{roleLabel}</span>
        </RunBriefPopover>
      </div>

      {enabledSkills.length > 0 && (
        <div className="space-y-1">
          <p className="text-[11px] text-muted-foreground">
            {t("settings.workflow.field.skills")}
          </p>
          <ul
            className="space-y-1.5"
            aria-label={t("settings.workflow.field.skills")}
          >
            {enabledSkills.map((binding) => {
              const resolved = resolveWorkflowSkill(
                binding.skillId,
                skillsQuery.data ?? [],
                skillsQuery.retiredSkillIds,
              );
              const skill = "skill" in resolved ? resolved.skill : undefined;
              const choice =
                "skill" in resolved
                  ? workflowSkillLabel(resolved.skill, pluginSourceName, t)
                  : unresolvedWorkflowSkillLabel(
                      binding.skillId,
                      resolved.status,
                      t,
                      localSkillNameForReference(
                        binding.skillId,
                        skillsQuery.retiredSkillIds,
                        skillsQuery.localSkillNamesForExport,
                      ),
                    );
              const status = choice.parts?.status;
              const description = skill?.description?.trim() ?? "";
              return (
                <li key={binding.skillId}>
                  <RunBriefPopover
                    title={choice.label}
                    body={
                      description === ""
                        ? t("workflowRun.inspector.catalogNoDescription")
                        : description
                    }
                    openLabel={t("workflowRun.inspector.skillOpen", {
                      name: choice.label,
                    })}
                  >
                    <span className="flex min-w-0 items-start gap-1 text-xs leading-4">
                      <span className="line-clamp-2 min-w-0 flex-1">
                        {workflowSkillNameAndSource(choice)}
                      </span>
                      {status !== undefined && (
                        <WorkflowSkillStatusBadge status={status} />
                      )}
                    </span>
                  </RunBriefPopover>
                </li>
              );
            })}
          </ul>
        </div>
      )}

      {enabledMcps.length > 0 && (
        <div className="space-y-1">
          <p className="text-[11px] text-muted-foreground">
            {t("settings.workflow.field.mcps")}
          </p>
          <ul
            className="space-y-1.5"
            aria-label={t("settings.workflow.field.mcps")}
          >
            {enabledMcps.map((mcp) => (
              <li key={mcp.mcpId}>
                <RunBriefPopover
                  title={mcpById.get(mcp.mcpId)?.displayName ?? mcp.mcpId}
                  body={
                    mcpById.get(mcp.mcpId)?.description ||
                    t("workflowRun.inspector.catalogNoDescription")
                  }
                  openLabel={t("workflowRun.inspector.mcpOpen", {
                    name: mcpById.get(mcp.mcpId)?.displayName ?? mcp.mcpId,
                  })}
                >
                  <span className="line-clamp-2 text-xs leading-4">
                    {mcpById.get(mcp.mcpId)?.displayName ?? mcp.mcpId}
                    <span className="block text-muted-foreground">
                      {mcp.mcpId}
                    </span>
                  </span>
                </RunBriefPopover>
              </li>
            ))}
          </ul>
        </div>
      )}

      <div className="space-y-1">
        <p className="text-[11px] text-muted-foreground">
          {t("settings.workflow.field.promptInactivity")}
        </p>
        <StaticValue
          value={
            config.promptInactivity === "unbounded"
              ? t("workflowRun.inspector.promptInactivityUnbounded")
              : config.promptInactivity === "wait"
                ? t("workflowRun.inspector.promptInactivityWait", {
                    minutes: WORKFLOW_WAIT_MINUTES,
                  })
                : t("workflowRun.inspector.promptInactivityTimeout")
          }
        />
      </div>

      <div className="space-y-1">
        <p className="text-[11px] text-muted-foreground">
          {t("settings.workflow.field.retry")}
        </p>
        <StaticValue value={retryText} />
      </div>
    </>
  );
}

/** Quiet static field chrome when there is no brief to preview. */
function StaticValue({ value }: { value: string }) {
  return (
    <RunSelectableText className={STATIC_FIELD_CLASS}>
      {value === "" ? "—" : value}
    </RunSelectableText>
  );
}

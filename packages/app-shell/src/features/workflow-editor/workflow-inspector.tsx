import { WorkflowAgentFailureBlockField } from "./workflow-agent-failure-block-field";
import { WorkflowAgentHandoffField } from "./workflow-agent-handoff-field";
import { WorkflowMcpFields } from "./workflow-mcp-fields";
import { WorkflowAgentRetryFields } from "./workflow-agent-retry-fields";
import { WorkflowAgentCompletionFields } from "./workflow-agent-completion-fields";
import { withoutAgentChecklist } from "./workflow-agent-completion-declaration";
import { WorkflowAgentInactivityField } from "./workflow-agent-inactivity-field";
import { WorkflowAgentCompletionField } from "./workflow-agent-completion-field";
import type { WorkflowMcpCatalogStatus } from "./mcp-catalog";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { WorkflowSkillName } from "./workflow-skill-name";
import {
  WorkflowSkillNodeReplacement,
  type WorkflowSkillReplacementActions,
} from "./workflow-skill-node-replacement";
import {
  IconChevronDown,
  IconPlus,
  IconSettings,
  IconTrash,
} from "@tabler/icons-react";
import {
  Button,
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  Input,
  Label,
  Popover,
  PopoverContent,
  PopoverTrigger,
  Select,
  SelectContent,
  SelectTrigger,
  SelectValue,
  Switch,
} from "@ora/ui";
import {
  DEFAULT_WORKFLOW_STRUCTURED_OUTPUT_SCHEMA,
  type WorkflowAgentConfig,
  type WorkflowAgentModel,
  type WorkflowNodeData,
  type WorkflowCapabilities,
  type WorkflowOutputBinding,
  type WorkflowVariableCatalogEntry,
  type WorkflowGlobalVariable,
  normalizeWorkflowAgentConfig,
  workflowAgentConfigVersion,
  workflowAgentRetryApplies,
} from "@ora/workflow-mock";
import type { Node } from "@xyflow/react";
import { type AgentEntry } from "../../state/hooks/use-agent-catalog";
import { AgentExecutionFields } from "./workflow-agent-execution-fields";
import type { WorkflowAgentCliStatus } from "../../state/hooks/use-workflow-agent-models";
import {
  WorkflowNodeDetailsHeader,
  WorkflowNodeDetailsLayout,
} from "./workflow-node-details";
import {
  InspectorField,
  WORKFLOW_FIELD_HELPER_CLASS,
  WORKFLOW_SWITCH_CLASS,
  WorkflowAddItemButton,
  WorkflowCollapsibleSection,
  WorkflowFailureRouteSwitch,
  WorkflowNodeSection,
} from "./workflow-form-fields";
import { WorkflowVariableDisplay } from "./workflow-variable-display";
import { WorkflowVariableSelectGroups } from "./workflow-variable-list";
import {
  WorkflowStructuredOutputDialog,
  WorkflowStructuredOutputSummary,
} from "./workflow-structured-output-dialog";
import type { ScriptDryRunWorkspaceOption } from "./script-dry-run-panel";

interface WorkflowInspectorProps {
  node: Node<WorkflowNodeData, "workflow"> | null;
  capabilities: WorkflowCapabilities;
  mcpCatalog?: WorkflowMcpCatalogStatus;
  variableCatalog: WorkflowVariableCatalogEntry[];
  agentModelsLoading?: boolean;
  agentModelsError?: boolean;
  onRetryAgentModels?: () => void;
  agents?: AgentEntry[];
  modelsByCli?: ReadonlyMap<string, WorkflowAgentModel[]>;
  cliStatus?: Readonly<Record<string, WorkflowAgentCliStatus>>;
  agentCatalogsLoading?: boolean;
  agentCatalogsError?: boolean;
  onRetryAgentCatalogs?: () => void;
  onUpdate: (node: Node<WorkflowNodeData, "workflow">) => void;
  onDelete: (nodeId: string) => void;
  onCloseNode: () => void;
  /** Whole-graph nodes, for detail panels whose configuration reads graph structure. */
  graphNodes?: Node<WorkflowNodeData, "workflow">[];
  /** Nodes included by backend reachability analysis, for launch conflict hints only. */
  executionNodes?: Node<WorkflowNodeData, "workflow">[];
  /** Workflow-wide declarations used by graph-aware detail panels. */
  globalVariables?: WorkflowGlobalVariable[];
  workflowOrigin?: string;
  /** Active local workspaces available for single-node script dry-run. */
  workflowId?: string;
  workspaces?: readonly ScriptDryRunWorkspaceOption[];
  skillReplacement?: WorkflowSkillReplacementActions;
}

/** Right-rail editor for the selected workflow node (definition only). */
export function WorkflowInspector(props: WorkflowInspectorProps) {
  if (props.node === null) {
    return <WorkflowInspectorEmpty />;
  }
  return (
    <WorkflowNodeInspector
      node={props.node}
      capabilities={props.capabilities}
      mcpCatalog={props.mcpCatalog}
      variableCatalog={props.variableCatalog}
      agentModelsLoading={props.agentModelsLoading ?? false}
      agentModelsError={props.agentModelsError ?? false}
      onRetryAgentModels={props.onRetryAgentModels}
      agents={props.agents}
      modelsByCli={props.modelsByCli}
      cliStatus={props.cliStatus}
      agentCatalogsLoading={props.agentCatalogsLoading ?? false}
      agentCatalogsError={props.agentCatalogsError ?? false}
      onRetryAgentCatalogs={props.onRetryAgentCatalogs}
      onUpdate={props.onUpdate}
      onDelete={props.onDelete}
      onClose={props.onCloseNode}
      graphNodes={props.graphNodes}
      executionNodes={props.executionNodes}
      globalVariables={props.globalVariables}
      workflowOrigin={props.workflowOrigin}
      workflowId={props.workflowId}
      workspaces={props.workspaces}
      skillReplacement={props.skillReplacement}
    />
  );
}

/** Shown when the inspector is open but no node is selected. */
function WorkflowInspectorEmpty() {
  const { t } = useTranslation();
  return (
    <aside className="flex h-full min-h-0 w-full min-w-0 flex-1 flex-col overflow-hidden border-l border-border bg-background">
      <div className="border-b border-border/80 px-4 py-3.5">
        <h3 className="text-[13px] font-semibold text-foreground">
          {t("settings.workflow.configuration")}
        </h3>
        <p className={`mt-1 ${WORKFLOW_FIELD_HELPER_CLASS}`}>
          {t("settings.workflow.selectNodeHint")}
        </p>
      </div>
      <div className="flex flex-1 flex-col items-center justify-center px-6 text-center">
        <span className="mb-3 flex size-10 items-center justify-center rounded-[var(--wf-radius-card)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]">
          <IconSettings className="size-5 text-muted-foreground" />
        </span>
        <p className="text-[13px] font-medium text-foreground">
          {t("settings.workflow.noSelection")}
        </p>
        <p className={`mt-1 max-w-56 ${WORKFLOW_FIELD_HELPER_CLASS}`}>
          {t("settings.workflow.noSelectionHint")}
        </p>
      </div>
    </aside>
  );
}

/** Edits a node in place with visible labels and progressive, kind-specific fields. */
function WorkflowNodeInspector({
  node,
  capabilities,
  mcpCatalog,
  variableCatalog,
  agentModelsLoading,
  agentModelsError,
  onRetryAgentModels,
  agents,
  modelsByCli,
  cliStatus,
  agentCatalogsLoading,
  agentCatalogsError,
  onRetryAgentCatalogs,
  onUpdate,
  onDelete,
  onClose,
  graphNodes,
  executionNodes,
  globalVariables,
  workflowOrigin,
  workflowId,
  workspaces,
  skillReplacement,
}: {
  node: Node<WorkflowNodeData, "workflow">;
  capabilities: WorkflowCapabilities;
  mcpCatalog?: WorkflowMcpCatalogStatus;
  variableCatalog: WorkflowVariableCatalogEntry[];
  agentModelsLoading: boolean;
  agentModelsError: boolean;
  onRetryAgentModels?: () => void;
  agents?: AgentEntry[];
  modelsByCli?: ReadonlyMap<string, WorkflowAgentModel[]>;
  cliStatus?: Readonly<Record<string, WorkflowAgentCliStatus>>;
  agentCatalogsLoading: boolean;
  agentCatalogsError: boolean;
  onRetryAgentCatalogs?: () => void;
  onUpdate: (node: Node<WorkflowNodeData, "workflow">) => void;
  onDelete: (nodeId: string) => void;
  onClose: () => void;
  /** Whole-graph nodes, for detail panels whose configuration reads graph structure. */
  graphNodes?: Node<WorkflowNodeData, "workflow">[];
  /** Nodes included by backend reachability analysis, for launch conflict hints only. */
  executionNodes?: Node<WorkflowNodeData, "workflow">[];
  globalVariables?: WorkflowGlobalVariable[];
  workflowOrigin?: string;
  workflowId?: string;
  workspaces?: readonly ScriptDryRunWorkspaceOption[];
  skillReplacement?: WorkflowSkillReplacementActions;
}) {
  const { t } = useTranslation();
  const nodeType = capabilities.nodeTypes.find(
    (candidate) => candidate.kind === node.data.kind,
  );
  if (nodeType === undefined) {
    throw new Error(
      `Missing workflow capability for node kind "${node.data.kind}"`,
    );
  }
  const agentConfig =
    node.data.agentConfig ??
    (node.data.kind === "agent"
      ? normalizeWorkflowAgentConfig(null)
      : undefined);
  // Agent and output keep their dedicated flat editors; the remaining kinds
  // use the Dify-style grouped layout so their details read as sections.
  const usesFlatLayout =
    node.data.kind === "agent" || node.data.kind === "output";
  const outputBindings =
    node.data.kind === "output" ? (node.data.outputs ?? []) : [];
  const updateOutputBindings = (next: WorkflowOutputBinding[]): void => {
    onUpdate({ ...node, data: { ...node.data, outputs: next } });
  };
  const updateOutputBinding = (
    index: number,
    patch: Partial<WorkflowOutputBinding>,
  ): void => {
    updateOutputBindings(
      outputBindings.map((binding, candidateIndex) =>
        candidateIndex === index ? { ...binding, ...patch } : binding,
      ),
    );
  };
  return (
    <aside
      data-workflow-inspector=""
      className="flex h-full min-h-0 w-full min-w-0 flex-1 flex-col overflow-hidden border-l border-border bg-background"
    >
      {usesFlatLayout ? (
        <>
          <WorkflowNodeDetailsHeader
            node={node}
            nodeType={nodeType}
            onUpdate={onUpdate}
            onClose={onClose}
          />
          <div className="min-h-0 min-w-0 flex-1 space-y-5 overflow-x-hidden overflow-y-auto px-4 py-4">
            {nodeType.configFields.includes("agent") && agentConfig != null && (
              <AgentConfigurationFields
                key={node.id}
                config={agentConfig}
                failureRoute={node.data.failureStrategy === "failBranch"}
                onFailureRouteChange={(enabled) =>
                  onUpdate({
                    ...node,
                    data: {
                      ...node.data,
                      failureStrategy: enabled ? "failBranch" : undefined,
                    },
                  })
                }
                capabilities={capabilities}
                mcpCatalog={mcpCatalog}
                modelsLoading={agentModelsLoading}
                modelsError={agentModelsError}
                onRetryModels={onRetryAgentModels}
                agents={agents}
                modelsByCli={modelsByCli}
                cliStatus={cliStatus}
                variableCatalog={variableCatalog}
                catalogsLoading={agentCatalogsLoading}
                catalogsError={agentCatalogsError}
                onRetryCatalogs={onRetryAgentCatalogs}
                executionNodes={executionNodes}
                skillReplacement={skillReplacement}
                failureBlockUnavailable={
                  node.parentId != null || node.data.containerId != null
                }
                onChange={(config) =>
                  onUpdate({
                    ...node,
                    data: { ...node.data, agentConfig: config },
                  })
                }
              />
            )}
            {node.data.kind === "output" && (
              <InspectorField
                label={t("settings.workflow.field.outputBindings")}
                htmlFor="workflow-output-bindings"
              >
                <div className="space-y-2.5">
                  {outputBindings.map((binding, bindingIndex) => {
                    const selectorInvalid =
                      (binding.name?.trim() ?? "") !== "" &&
                      (binding.variableSelector.length < 2 ||
                        binding.variableSelector[0] === "" ||
                        binding.variableSelector[1] === "");
                    return (
                      <div
                        className="flex items-start gap-1.5"
                        key={bindingIndex}
                      >
                        <div className="min-w-0 flex-1 space-y-2 rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] p-2.5">
                          <Input
                            value={binding.name}
                            aria-label={t(
                              "settings.workflow.field.outputBindingName",
                              { index: bindingIndex + 1 },
                            )}
                            placeholder={t(
                              "settings.workflow.field.outputBindingNamePlaceholder",
                            )}
                            className="h-8 w-full bg-background"
                            onChange={(event) =>
                              updateOutputBinding(bindingIndex, {
                                name: event.target.value,
                              })
                            }
                          />
                          <Select
                            value={binding.variableSelector.join(".")}
                            onValueChange={(value) => {
                              if (value !== null) {
                                updateOutputBinding(bindingIndex, {
                                  variableSelector: value
                                    .split(".")
                                    .map((part) => part.trim())
                                    .filter((part) => part !== ""),
                                });
                              }
                            }}
                          >
                            <SelectTrigger
                              className="h-8 w-full bg-background"
                              aria-invalid={selectorInvalid}
                              aria-label={t(
                                "settings.workflow.field.outputBindingSelector",
                                { index: bindingIndex + 1 },
                              )}
                            >
                              <SelectValue placeholder="node.variable.path">
                                {(() => {
                                  const selector =
                                    binding.variableSelector.join(".");
                                  const variable = variableCatalog.find(
                                    (candidate) =>
                                      candidate.selector.join(".") === selector,
                                  );
                                  if (variable === undefined) {
                                    return selector;
                                  }
                                  return (
                                    <WorkflowVariableDisplay
                                      variable={variable}
                                      nodeName={
                                        variable.sourceNodeTitle ??
                                        (variable.scope === "global"
                                          ? t(
                                              "settings.workflow.globalVariables",
                                            )
                                          : variable.sourceNodeId)
                                      }
                                    />
                                  );
                                })()}
                              </SelectValue>
                            </SelectTrigger>
                            <SelectContent
                              alignItemWithTrigger={false}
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
                        </div>
                        {outputBindings.length > 1 && (
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon-sm"
                            className="mt-1 shrink-0 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                            aria-label={t(
                              "settings.workflow.field.outputBindingRemove",
                              { index: bindingIndex + 1 },
                            )}
                            onClick={() =>
                              updateOutputBindings(
                                outputBindings.filter(
                                  (_, candidateIndex) =>
                                    candidateIndex !== bindingIndex,
                                ),
                              )
                            }
                          >
                            <IconTrash className="size-3.5" />
                          </Button>
                        )}
                      </div>
                    );
                  })}
                  <WorkflowAddItemButton
                    onClick={() =>
                      updateOutputBindings([
                        ...outputBindings,
                        {
                          name: `result-${outputBindings.length + 1}`,
                          variableSelector: [],
                        },
                      ])
                    }
                  >
                    <IconPlus className="size-3.5" />
                    {t("settings.workflow.field.outputBindingAdd")}
                  </WorkflowAddItemButton>
                </div>
              </InspectorField>
            )}
          </div>
        </>
      ) : (
        <WorkflowNodeDetailsLayout
          node={node}
          nodeType={nodeType}
          capabilities={capabilities}
          variableCatalog={variableCatalog}
          onUpdate={onUpdate}
          onClose={onClose}
          graphNodes={graphNodes}
          globalVariables={globalVariables}
          workflowOrigin={workflowOrigin}
          workflowId={workflowId}
          workspaces={workspaces}
        />
      )}
      <div className="shrink-0 border-t border-border/80 px-4 py-3">
        <Button
          variant="ghost"
          size="sm"
          className="h-8 w-full justify-start gap-2 rounded-[var(--wf-radius-control)] text-[12.5px] text-destructive hover:bg-destructive/10 hover:text-destructive"
          onClick={() => onDelete(node.id)}
          disabled={node.data.kind === "start"}
        >
          <IconTrash className="size-3.5" />
          {t("settings.workflow.deleteNode")}
        </Button>
      </div>
    </aside>
  );
}

/** Edits optional structured parsing without changing the node's persisted raw output. */
function AgentConfigurationFields({
  config: rawConfig,
  failureRoute,
  onFailureRouteChange,
  capabilities,
  mcpCatalog,
  modelsLoading,
  modelsError,
  onRetryModels,
  agents,
  modelsByCli,
  cliStatus,
  variableCatalog,
  catalogsLoading,
  catalogsError,
  onRetryCatalogs,
  failureBlockUnavailable,
  executionNodes = [],
  skillReplacement,
  onChange,
}: {
  config: WorkflowAgentConfig;
  failureRoute: boolean;
  onFailureRouteChange: (enabled: boolean) => void;
  capabilities: WorkflowCapabilities;
  mcpCatalog?: WorkflowMcpCatalogStatus;
  modelsLoading: boolean;
  modelsError: boolean;
  onRetryModels?: () => void;
  agents?: AgentEntry[];
  modelsByCli?: ReadonlyMap<string, WorkflowAgentModel[]>;
  cliStatus?: Readonly<Record<string, WorkflowAgentCliStatus>>;
  variableCatalog: WorkflowVariableCatalogEntry[];
  catalogsLoading: boolean;
  catalogsError: boolean;
  onRetryCatalogs?: () => void;
  executionNodes?: Node<WorkflowNodeData, "workflow">[];
  skillReplacement?: WorkflowSkillReplacementActions;
  failureBlockUnavailable: boolean;
  onChange: (config: WorkflowAgentConfig) => void;
}) {
  const { t } = useTranslation();
  const [rolePickerOpen, setRolePickerOpen] = useState(false);
  const [skillPickerOpen, setSkillPickerOpen] = useState(false);
  const [structuredOutputDialogOpen, setStructuredOutputDialogOpen] =
    useState(false);
  // Older drafts may omit `mcps`; normalize before any list access.
  const config = normalizeWorkflowAgentConfig(rawConfig);
  // Alias the narrowed structured setting so spreading it keeps its discriminant.
  const structuredContract =
    config.outputContract?.type === "structured" ? config.outputContract : null;
  const configuredSkillIds = new Set(
    config.skills.map(
      (skill) =>
        capabilities.resolveSkill?.(skill.skillId).catalogId ?? skill.skillId,
    ),
  );
  const availableSkills = capabilities.skills.filter(
    (skill) => !configuredSkillIds.has(skill.value),
  );
  const invocations = new Map<string, Set<string>>();
  for (const node of executionNodes) {
    for (const binding of node.data.agentConfig?.skills ?? []) {
      if (!binding.enabled) continue;
      const resolved = capabilities.resolveSkill?.(binding.skillId);
      if (!resolved?.catalogId || !resolved.invocationName) continue;
      const ids = invocations.get(resolved.invocationName) ?? new Set<string>();
      ids.add(resolved.catalogId);
      invocations.set(resolved.invocationName, ids);
    }
  }
  const conflictingNames = [...invocations]
    .filter(([, ids]) => ids.size > 1)
    .map(([name]) => name);
  const enabledSkillCount = config.skills.filter(
    (skill) => skill.enabled,
  ).length;
  const configuredRole = capabilities.roles.find(
    (role) => role.value === config.roleId,
  );
  const noRoleOption = { value: "", label: t("settings.workflow.noRole") };
  const selectedRole =
    configuredRole ??
    (config.roleId === ""
      ? noRoleOption
      : { value: config.roleId, label: config.roleId });
  // The empty option is always selectable; an out-of-catalog role stays visible so it can be re-picked.
  const selectableRoles =
    configuredRole === undefined && config.roleId !== ""
      ? [noRoleOption, selectedRole, ...capabilities.roles]
      : [noRoleOption, ...capabilities.roles];

  /** Adds a new Skill in its enabled state, preserving configuration order. */
  function addSkill(skillId: string): void {
    onChange({
      ...config,
      skills: [...config.skills, { skillId, enabled: true }],
    });
    setSkillPickerOpen(false);
  }

  /** Updates only the enabled state of a configured Skill. */
  function setSkillEnabled(skillId: string, enabled: boolean): void {
    onChange({
      ...config,
      skills: config.skills.map((skill) =>
        skill.skillId === skillId ? { ...skill, enabled } : skill,
      ),
    });
  }

  /** Removes a configured Skill without affecting the remaining selection order. */
  function removeSkill(skillId: string): void {
    onChange({
      ...config,
      skills: config.skills.filter((skill) => skill.skillId !== skillId),
    });
  }

  const enabledMcpCount = config.mcps.filter((mcp) => mcp.enabled).length;
  const capabilitiesSummary = [
    enabledSkillCount > 0 ? `${enabledSkillCount} Skill` : null,
    enabledMcpCount > 0 ? `${enabledMcpCount} MCP` : null,
  ]
    .filter((entry): entry is string => entry !== null)
    .join(" · ");
  const interactionSummary = [
    config.interactive === true
      ? t("settings.workflow.field.interactive")
      : null,
    config.handoff === true ? t("settings.workflow.handoff.toggle") : null,
    structuredContract !== null
      ? t("settings.workflow.field.structuredOutput")
      : null,
  ]
    .filter((entry): entry is string => entry !== null)
    .join(" · ");
  const retryEnabled =
    workflowAgentRetryApplies(config) && config.retry?.enabled !== false;
  const reliabilitySummary = [
    failureRoute ? t("settings.workflow.failurePort") : null,
    retryEnabled ? t("settings.workflow.field.retry") : null,
  ]
    .filter((entry): entry is string => entry !== null)
    .join(" · ");

  return (
    <>
      <WorkflowNodeSection title={t("settings.workflow.section.core")}>
        <AgentExecutionFields
          allowAgentRestriction
          {...{
            config,
            capabilities,
            modelsLoading,
            modelsError,
            onRetryModels,
            agents,
            modelsByCli,
            cliStatus,
            variableCatalog,
          }}
          onChange={(patch) => onChange({ ...config, ...patch })}
        />
        <InspectorField
          label={t("settings.workflow.field.role")}
          htmlFor="workflow-agent-role"
        >
          <Popover open={rolePickerOpen} onOpenChange={setRolePickerOpen}>
            <PopoverTrigger
              render={
                <Button
                  id="workflow-agent-role"
                  type="button"
                  variant="outline"
                  className="h-8 w-full min-w-0 shrink justify-between overflow-hidden rounded-[var(--wf-radius-control)] border-foreground/18 bg-background px-2.5 text-[13px] font-normal hover:border-foreground/30 hover:bg-background dark:border-white/15 dark:bg-input/30 dark:hover:border-white/28 dark:hover:bg-input/45"
                  disabled={catalogsLoading && selectableRoles.length === 0}
                  aria-label={t("settings.workflow.field.role")}
                />
              }
            >
              <span className="flex w-full min-w-0 items-center justify-between gap-2">
                <span className="min-w-0 flex-1 truncate text-left">
                  {selectedRole.label}
                </span>
                <IconChevronDown
                  data-testid="workflow-agent-role-chevron"
                  className="size-3.5 shrink-0 text-muted-foreground"
                />
              </span>
            </PopoverTrigger>
            <PopoverContent
              align="start"
              className="w-[min(18rem,calc(100vw-2rem))] rounded-[10px] p-0"
            >
              <Command>
                <CommandInput
                  aria-label={t("settings.workflow.searchAvailableRoles")}
                  placeholder={t("settings.workflow.searchAvailableRoles")}
                  className="text-[13px]"
                />
                <CommandList className="max-h-60">
                  <CommandEmpty className="py-6 text-center text-[12px]">
                    <div className="space-y-2">
                      <p>
                        {catalogsLoading
                          ? t("settings.roles.loading")
                          : t("settings.workflow.noAvailableRoles")}
                      </p>
                      {catalogsError && onRetryCatalogs !== undefined && (
                        <Button
                          type="button"
                          variant="secondary"
                          size="sm"
                          onClick={onRetryCatalogs}
                        >
                          {t("common.retry")}
                        </Button>
                      )}
                    </div>
                  </CommandEmpty>
                  <CommandGroup>
                    {selectableRoles.map((role) => (
                      <CommandItem
                        key={role.value}
                        value={`${role.label} ${role.value}`}
                        data-checked={
                          role.value === config.roleId ? "true" : undefined
                        }
                        className="min-h-[30px] rounded-[6px] px-2.5 py-1.5 text-[12.5px]"
                        onSelect={() => {
                          onChange({ ...config, roleId: role.value });
                          setRolePickerOpen(false);
                        }}
                      >
                        <span className="min-w-0 flex-1 truncate">
                          {role.label}
                        </span>
                      </CommandItem>
                    ))}
                  </CommandGroup>
                </CommandList>
              </Command>
            </PopoverContent>
          </Popover>
        </InspectorField>
      </WorkflowNodeSection>

      <WorkflowCollapsibleSection
        title={t("settings.workflow.section.capabilities")}
        summary={capabilitiesSummary}
        defaultOpen
      >
        <fieldset className="min-w-0 space-y-2">
          <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
            <legend className="min-w-0 text-[12.5px] font-medium text-foreground/90">
              {t("settings.workflow.field.skills")}
            </legend>
            <div className="flex shrink-0 items-center gap-1.5">
              <span className="whitespace-nowrap text-[11px] tabular-nums text-muted-foreground">
                {t("settings.workflow.enabledSkillCount", {
                  enabled: enabledSkillCount,
                  total: config.skills.length,
                })}
              </span>
              <Popover open={skillPickerOpen} onOpenChange={setSkillPickerOpen}>
                <PopoverTrigger
                  render={
                    <Button
                      id="workflow-add-skill"
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      disabled={
                        catalogsLoading && capabilities.skills.length === 0
                      }
                      aria-label={t("settings.workflow.addSkill")}
                    />
                  }
                >
                  <IconPlus className="size-3.5" />
                </PopoverTrigger>
                <PopoverContent
                  align="end"
                  className="w-[min(18rem,calc(100vw-2rem))] rounded-[10px] p-0"
                >
                  <Command>
                    <CommandInput
                      aria-label={t("settings.workflow.searchAvailableSkills")}
                      placeholder={t("settings.workflow.searchAvailableSkills")}
                      className="text-[13px]"
                    />
                    <CommandList className="max-h-60">
                      <CommandEmpty className="py-6 text-center text-[12px]">
                        <div className="space-y-2">
                          <p>
                            {catalogsLoading
                              ? t("settings.skills.loading")
                              : t("settings.workflow.noAvailableSkills")}
                          </p>
                          {catalogsError && onRetryCatalogs !== undefined && (
                            <Button
                              type="button"
                              variant="secondary"
                              size="sm"
                              onClick={onRetryCatalogs}
                            >
                              {t("common.retry")}
                            </Button>
                          )}
                        </div>
                      </CommandEmpty>
                      <CommandGroup>
                        {availableSkills.map((skill) => (
                          <CommandItem
                            key={skill.value}
                            // Two lines would read as one run-on name; the label keeps them apart.
                            aria-label={skill.label}
                            value={`${skill.label} ${skill.value}`}
                            className="rounded-[6px] px-2.5 py-1.5"
                            onSelect={() => addSkill(skill.value)}
                          >
                            <WorkflowSkillName skill={skill} />
                          </CommandItem>
                        ))}
                      </CommandGroup>
                    </CommandList>
                  </Command>
                </PopoverContent>
              </Popover>
            </div>
          </div>
          <p className={WORKFLOW_FIELD_HELPER_CLASS}>
            {t("settings.workflow.skillRequirementHint")}
          </p>
          <div className="min-w-0 divide-y divide-border/60 overflow-hidden rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/45">
            {conflictingNames.length > 0 && (
              <p
                role="status"
                className="bg-amber-500/10 px-3 py-2 text-[11.5px] leading-[1.45] text-amber-800 dark:text-amber-300"
              >
                {t("settings.workflow.skillInvocationConflict", {
                  names: conflictingNames.join(", "),
                })}
              </p>
            )}
            {config.skills.map((configuredSkill) => {
              const skill = capabilities.resolveSkill?.(
                configuredSkill.skillId,
              ) ??
                capabilities.skills.find(
                  (candidate) => candidate.value === configuredSkill.skillId,
                ) ?? {
                  value: configuredSkill.skillId,
                  label: configuredSkill.skillId,
                };
              return (
                <div
                  key={configuredSkill.skillId}
                  className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-2 px-3 py-2"
                >
                  <WorkflowSkillName skill={skill} />
                  <Switch
                    size="sm"
                    className={WORKFLOW_SWITCH_CLASS}
                    checked={configuredSkill.enabled}
                    aria-label={t("settings.workflow.toggleSkill", {
                      name: skill.label,
                    })}
                    onCheckedChange={(enabled) =>
                      setSkillEnabled(configuredSkill.skillId, enabled)
                    }
                  />
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    className="shrink-0 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                    aria-label={t("settings.workflow.removeSkill", {
                      name: skill.label,
                    })}
                    onClick={() => removeSkill(configuredSkill.skillId)}
                  >
                    <IconTrash className="size-3.5" />
                  </Button>
                  {skillReplacement !== undefined && (
                    <WorkflowSkillNodeReplacement
                      reference={configuredSkill.skillId}
                      actions={skillReplacement}
                    />
                  )}
                </div>
              );
            })}
            {config.skills.length === 0 && (
              <p className="px-3 py-3 text-[12px] text-muted-foreground">
                {t("settings.workflow.noConfiguredSkills")}
              </p>
            )}
          </div>
        </fieldset>
        <WorkflowMcpFields
          config={config}
          choices={capabilities.mcps ?? []}
          catalog={mcpCatalog}
          onChange={onChange}
        />
      </WorkflowCollapsibleSection>

      <WorkflowCollapsibleSection
        title={t("settings.workflow.section.interactionAndOutput")}
        summary={interactionSummary}
        defaultOpen
      >
        <div className="min-w-0 space-y-2">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0 space-y-1">
              <Label
                htmlFor="workflow-agent-interactive"
                className="text-[12.5px] font-medium text-foreground/90"
              >
                {t("settings.workflow.field.interactive")}
              </Label>
              <p className={WORKFLOW_FIELD_HELPER_CLASS}>
                {t("settings.workflow.field.interactiveDescription")}
              </p>
            </div>
            <Switch
              id="workflow-agent-interactive"
              className={WORKFLOW_SWITCH_CLASS}
              checked={config.interactive ?? false}
              onCheckedChange={(interactive) => {
                const next: WorkflowAgentConfig = {
                  ...config,
                  interactive,
                  completionSignal: interactive
                    ? config.failureBlock != null
                      ? ("agent" as const)
                      : (config.completionSignal ?? ("agent" as const))
                    : undefined,
                };
                if (interactive && next.completionSignal === "agent") {
                  if (config.autoAcceptAgentCompletion !== undefined) {
                    next.autoAcceptAgentCompletion =
                      config.autoAcceptAgentCompletion;
                  }
                } else {
                  delete next.autoAcceptAgentCompletion;
                }
                if (!interactive) {
                  delete next.completionSignal;
                  // The runtime checklist only exists on interactive nodes; turning interactive
                  // off drops the opt-in and clears a checklist-only completion declaration so no
                  // invalid graph stays behind.
                  const completion = withoutAgentChecklist(config.completion);
                  if (completion === undefined) {
                    delete next.completion;
                  } else {
                    next.completion = completion;
                  }
                }
                onChange({
                  ...next,
                  schemaVersion: workflowAgentConfigVersion(
                    next,
                    failureBlockUnavailable,
                  ),
                });
              }}
            />
          </div>
          {failureBlockUnavailable && config.interactive === true && (
            <p role="status" className={WORKFLOW_FIELD_HELPER_CLASS}>
              {t("settings.workflow.field.scopedInteractiveNotice")}
            </p>
          )}
        </div>
        <WorkflowAgentFailureBlockField
          config={config}
          inContainer={failureBlockUnavailable}
          onChange={onChange}
        />
        <WorkflowAgentHandoffField
          config={config}
          inContainer={failureBlockUnavailable}
          onChange={onChange}
        />
        <WorkflowAgentInactivityField config={config} onChange={onChange} />
        {config.interactive === true && (
          <WorkflowAgentCompletionField
            config={config}
            inContainer={failureBlockUnavailable}
            onChange={onChange}
          />
        )}
        <div className="min-w-0 space-y-2">
          <div className="flex items-center justify-between gap-3">
            <Label
              htmlFor="workflow-agent-output-contract"
              className="text-[12.5px] font-medium text-foreground/90"
            >
              {t("settings.workflow.field.structuredOutput")}
            </Label>
            <Switch
              id="workflow-agent-output-contract"
              className={WORKFLOW_SWITCH_CLASS}
              checked={structuredContract !== null}
              onCheckedChange={(enabled) => {
                if (!enabled) {
                  onChange({
                    ...config,
                    outputContract: undefined,
                  });
                  return;
                }
                const schema = structuredClone(
                  DEFAULT_WORKFLOW_STRUCTURED_OUTPUT_SCHEMA,
                );
                onChange({
                  ...config,
                  outputContract: { type: "structured", schema },
                });
              }}
            />
          </div>
          {structuredContract !== null && (
            <div className="pt-0.5">
              <WorkflowStructuredOutputSummary
                schema={structuredContract.schema}
                onConfigure={() => setStructuredOutputDialogOpen(true)}
              />
              <WorkflowStructuredOutputDialog
                open={structuredOutputDialogOpen}
                schema={structuredContract.schema}
                onOpenChange={setStructuredOutputDialogOpen}
                onSave={(schema) =>
                  onChange({
                    ...config,
                    outputContract: { type: "structured", schema },
                  })
                }
              />
            </div>
          )}
        </div>
        {(config.interactive === true || config.completion !== undefined) && (
          <WorkflowAgentCompletionFields
            config={config}
            inContainer={failureBlockUnavailable}
            onChange={onChange}
          />
        )}
      </WorkflowCollapsibleSection>

      <WorkflowCollapsibleSection
        title={t("settings.workflow.section.faultTolerance")}
        summary={reliabilitySummary}
        defaultOpen
      >
        <WorkflowFailureRouteSwitch
          id="workflow-agent-failure-route"
          label={t("settings.workflow.field.failureRoute")}
          checked={failureRoute}
          onCheckedChange={onFailureRouteChange}
        />
        {/* Interactive nodes wait for a person instead of rerunning, so the setting would be inert. */}
        {workflowAgentRetryApplies(config) && (
          <WorkflowAgentRetryFields config={config} onChange={onChange} />
        )}
      </WorkflowCollapsibleSection>
    </>
  );
}

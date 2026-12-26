import { useLocalModelPreview } from "./local-model-preview";
import {
  automaticExecutor,
  followsRunner,
} from "../../state/data/workflow-executor";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { IconRobot, IconLoader2, IconChevronDown } from "@tabler/icons-react";
import {
  Button,
  Switch,
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@ora/ui";
import type {
  WorkflowVariableCatalogEntry,
  WorkflowAgentModel,
  WorkflowAgentConfig,
  WorkflowCapabilities,
} from "@ora/workflow-mock";
import { PluginLogoMark } from "../settings/plugin-logo";
import {
  agentLabel,
  type AgentEntry,
} from "../../state/hooks/use-agent-catalog";
import type { WorkflowAgentCliStatus } from "../../state/hooks/use-workflow-agent-models";
import { WorkflowPromptEditor } from "./workflow-prompt-editor";
import {
  InspectorField,
  WORKFLOW_FIELD_HELPER_CLASS,
  WORKFLOW_SWITCH_CLASS,
} from "./workflow-form-fields";

/**
 * Catalog labels are stored as `agent · model` for the flat picker; the
 * two-section menu shows the model name alone, matching chat.
 */
function workflowModelDisplayName(
  model: WorkflowAgentModel,
  agents: readonly AgentEntry[],
): string {
  const prefix = `${agentLabel(agents, model.agentCli)} · `;
  return model.label.startsWith(prefix)
    ? model.label.slice(prefix.length)
    : model.label;
}

export function AgentExecutionFields({
  allowAutomatic = false,
  showValidation,
  config,
  capabilities,
  agents,
  modelsByCli,
  cliStatus,
  modelsLoading = false,
  modelsError,
  onRetryModels,
  variableCatalog,
  onChange,
}: {
  allowAutomatic?: boolean;
  showValidation?: boolean;
  config: Pick<WorkflowAgentConfig, "executor" | "prompt">;
  capabilities: Pick<WorkflowCapabilities, "agentModels">;
  agents?: AgentEntry[];
  modelsByCli?: ReadonlyMap<string, WorkflowAgentModel[]>;
  cliStatus?: Readonly<Record<string, WorkflowAgentCliStatus>>;
  modelsLoading?: boolean;
  modelsError?: boolean;
  onRetryModels?: () => void;
  variableCatalog: WorkflowVariableCatalogEntry[];
  onChange: (
    patch: Partial<Pick<WorkflowAgentConfig, "executor" | "prompt">>,
  ) => void;
}) {
  const { t } = useTranslation();
  const [modelPickerOpen, setModelPickerOpen] = useState(false);
  const offeredAgents = agents ?? [];
  const preview = useLocalModelPreview()(config.executor);
  const currentAgentCli = preview?.agentCli ?? config.executor.agentCli;
  const configuredModel = capabilities.agentModels.find(
    (model) =>
      model.agentCli === config.executor.agentCli &&
      model.modelId === config.executor.modelId,
  );
  const selectedModel = configuredModel ?? {
    agentCli: config.executor.agentCli,
    modelId: config.executor.modelId,
    label: `${agentLabel(offeredAgents, config.executor.agentCli)} · ${config.executor.modelId}`,
  };
  const modelsForSelectedCli =
    modelsByCli?.get(currentAgentCli) ??
    capabilities.agentModels.filter(
      (model) => model.agentCli === currentAgentCli,
    );
  const selectedCliStatus = cliStatus?.[currentAgentCli];
  // Model discovery is per-CLI: the selected CLI is loading, so the model
  // group below is still on its way rather than genuinely empty.
  const selectedCliLoading =
    modelsLoading || selectedCliStatus?.isLoading === true;
  // A node always shows its model name; when the executor is not backed by a
  // discovered model (e.g. a CLI that failed to report one) the full
  // `agent · model` pair is shown instead so the agent pick stays legible.
  const automatic = followsRunner(config.executor);
  const selectedModelName =
    preview?.label ??
    (automatic
      ? t("settings.workflow.automaticModel")
      : configuredModel === undefined
        ? selectedModel.label
        : workflowModelDisplayName(selectedModel, offeredAgents));
  /**
   * Switches the node onto another agent. Keeps the current model id when that
   * agent offers it; otherwise falls back to the first discovered model so the
   * executor pair stays catalog-backed. An agent with no discovered models keeps
   * the current id rather than inventing one — the model group then shows the
   * empty state and the pick stays visible (never reverted).
   */
  function selectAgentCli(agentCli: string): void {
    if (agentCli === currentAgentCli) {
      return;
    }
    const models =
      modelsByCli?.get(agentCli) ??
      capabilities.agentModels.filter((model) => model.agentCli === agentCli);
    const kept = models.find(
      (model) => model.modelId === config.executor.modelId,
    );
    onChange({
      executor: {
        ...config.executor,
        agentCli,
        modelId: kept?.modelId ?? models[0]?.modelId ?? config.executor.modelId,
      },
    });
  }

  return (
    <>
      <InspectorField
        label={t("settings.workflow.field.agentModel")}
        htmlFor="workflow-agent-model"
      >
        <Popover open={modelPickerOpen} onOpenChange={setModelPickerOpen}>
          <PopoverTrigger
            render={
              <Button
                id="workflow-agent-model"
                type="button"
                variant="outline"
                className="h-8 w-full min-w-0 shrink justify-between overflow-hidden rounded-[var(--wf-radius-control)] border-foreground/18 bg-background px-2.5 text-[13px] font-normal hover:border-foreground/30 hover:bg-background dark:border-white/15 dark:bg-input/30 dark:hover:border-white/28 dark:hover:bg-input/45"
                disabled={
                  !allowAutomatic &&
                  (automatic ||
                    (capabilities.agentModels.length === 0 &&
                      !selectedCliLoading))
                }
                aria-label={t("settings.workflow.field.agentModel")}
              />
            }
          >
            <span className="flex w-full min-w-0 items-center justify-between gap-2">
              <span className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden text-left">
                <PluginLogoMark
                  logo={
                    offeredAgents.find(
                      (agent) => agent.agentRef === currentAgentCli,
                    )?.logo
                  }
                  fallback={IconRobot}
                  className="size-3.5 shrink-0 object-contain"
                />
                <span className="min-w-0 truncate">{selectedModelName}</span>
              </span>
              {selectedCliLoading ? (
                <IconLoader2
                  data-testid="workflow-agent-model-loading"
                  className="size-3.5 shrink-0 animate-spin text-muted-foreground"
                  aria-hidden="true"
                />
              ) : (
                <IconChevronDown
                  data-testid="workflow-agent-model-chevron"
                  className="size-3.5 shrink-0 text-muted-foreground"
                />
              )}
            </span>
          </PopoverTrigger>
          <PopoverContent
            align="start"
            className="w-[min(18rem,calc(100vw-2rem))] rounded-[10px] p-0"
          >
            <Command>
              <CommandInput
                aria-label={t("settings.workflow.searchAvailableAgentModels")}
                placeholder={t("settings.workflow.searchAvailableAgentModels")}
                className="text-[13px]"
              />
              <CommandList className="max-h-72">
                <CommandEmpty className="py-6 text-center text-[12px]">
                  <div className="space-y-2">
                    <p>
                      {modelsLoading
                        ? t("chat.modelSelector.loading")
                        : t("settings.workflow.noAvailableAgentModels")}
                    </p>
                    {modelsError && onRetryModels !== undefined && (
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        onClick={onRetryModels}
                      >
                        {t("common.retry")}
                      </Button>
                    )}
                  </div>
                </CommandEmpty>
                {allowAutomatic && (
                  <CommandGroup>
                    <CommandItem
                      value={t("settings.workflow.automaticModel")}
                      data-checked={automatic ? "true" : undefined}
                      className="min-h-[30px] rounded-[6px] px-2.5 py-1.5 text-[12.5px]"
                      onSelect={() => {
                        if (!automatic)
                          onChange({ executor: { ...automaticExecutor } });
                        setModelPickerOpen(false);
                      }}
                    >
                      {t("settings.workflow.automaticModel")}
                    </CommandItem>
                  </CommandGroup>
                )}
                <CommandGroup
                  heading={t("chat.modelSelector.agent")}
                  className="**:[[cmdk-group-heading]]:px-2.5 **:[[cmdk-group-heading]]:font-medium"
                >
                  {offeredAgents.map((agent) => {
                    const cliLoading =
                      cliStatus?.[agent.agentRef]?.isLoading === true;
                    const isSelectedAgent =
                      !cliLoading && agent.agentRef === currentAgentCli;
                    return (
                      <CommandItem
                        key={agent.agentRef}
                        disabled={
                          automatic &&
                          !capabilities.agentModels.some(
                            (model) => model.agentCli === agent.agentRef,
                          )
                        }
                        value={`${agent.label} agent`}
                        data-checked={isSelectedAgent ? "true" : undefined}
                        className={
                          cliLoading
                            ? "min-h-[30px] gap-2 rounded-[6px] px-2.5 py-1.5 text-[12.5px] [&>svg:last-child]:hidden"
                            : "min-h-[30px] gap-2 rounded-[6px] px-2.5 py-1.5 text-[12.5px]"
                        }
                        onSelect={() => selectAgentCli(agent.agentRef)}
                      >
                        <PluginLogoMark
                          logo={agent.logo}
                          fallback={IconRobot}
                          className="size-3.5 object-contain"
                        />
                        <span className="min-w-0 flex-1 truncate">
                          {agent.label}
                        </span>
                        {cliLoading ? (
                          <IconLoader2 className="ml-auto size-3.5 shrink-0 animate-spin text-muted-foreground" />
                        ) : null}
                      </CommandItem>
                    );
                  })}
                </CommandGroup>
                <CommandGroup
                  heading={
                    automatic ? undefined : t("chat.modelSelector.model")
                  }
                  className="**:[[cmdk-group-heading]]:px-2.5 **:[[cmdk-group-heading]]:font-medium"
                >
                  {automatic ? null : modelsForSelectedCli.length === 0 ? (
                    <p className="px-2.5 py-4 text-center text-[12px] text-muted-foreground">
                      {t(
                        selectedCliLoading
                          ? "chat.modelSelector.loading"
                          : "settings.workflow.noAvailableAgentModels",
                      )}
                    </p>
                  ) : (
                    modelsForSelectedCli.map((model) => {
                      const name = workflowModelDisplayName(
                        model,
                        offeredAgents,
                      );
                      const isSelectedModel =
                        model.modelId ===
                        (preview?.modelId ?? config.executor.modelId);
                      return (
                        <CommandItem
                          key={`${model.agentCli}:${model.modelId}`}
                          value={`${name} ${model.modelId}`}
                          data-checked={isSelectedModel ? "true" : undefined}
                          className="min-h-[30px] gap-2 rounded-[6px] px-2.5 py-1.5 text-[12.5px] whitespace-normal"
                          onSelect={() => {
                            onChange({
                              executor: {
                                ...config.executor,
                                agentCli: model.agentCli,
                                modelId: model.modelId,
                              },
                            });
                            setModelPickerOpen(false);
                          }}
                        >
                          <span className="min-w-0 flex-1 break-words">
                            {name}
                          </span>
                        </CommandItem>
                      );
                    })
                  )}
                </CommandGroup>
              </CommandList>
            </Command>
          </PopoverContent>
        </Popover>
        {preview && (
          <p className={`mt-1 break-words ${WORKFLOW_FIELD_HELPER_CLASS}`}>
            {t("settings.workflow.localModelPreview", {
              original: selectedModel.label,
            })}
          </p>
        )}
        {allowAutomatic && !automatic && (
          <label className="mt-1.5 flex cursor-pointer items-center gap-2 text-[12px] text-muted-foreground">
            <Switch
              size="sm"
              className={WORKFLOW_SWITCH_CLASS}
              checked={config.executor.onlyAgent === true}
              onCheckedChange={(value) =>
                onChange({
                  executor: {
                    ...config.executor,
                    onlyAgent: value === true,
                  },
                })
              }
            />
            {t("settings.workflow.onlyAgent")}
          </label>
        )}
      </InspectorField>
      <InspectorField
        label={t("settings.workflow.field.prompt")}
        htmlFor="workflow-agent-prompt"
      >
        <WorkflowPromptEditor
          showValidation={showValidation}
          value={config.prompt}
          variableCatalog={variableCatalog}
          ariaLabel={t("settings.workflow.field.prompt")}
          insertVariableLabel={t("settings.workflow.field.insertVariable")}
          onChange={(prompt) => onChange({ prompt })}
        />
      </InspectorField>
    </>
  );
}

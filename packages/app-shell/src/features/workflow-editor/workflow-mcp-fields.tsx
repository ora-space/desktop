import { useState } from "react";
import { useTranslation } from "react-i18next";
import { OverflowText } from "../../components/overflow-text";
import { IconPlus, IconTrash } from "@tabler/icons-react";
import {
  Button,
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  Popover,
  PopoverContent,
  PopoverTrigger,
  Switch,
} from "@ora/ui";
import type {
  WorkflowAgentConfig,
  WorkflowMcpChoice,
} from "@ora/workflow-mock";
import type { WorkflowMcpCatalogStatus } from "./mcp-catalog";
import {
  WORKFLOW_FIELD_HELPER_CLASS,
  WORKFLOW_SWITCH_CLASS,
} from "./workflow-form-fields";

/** Edits node-local intent while preserving bindings whose installed plugin is unavailable. */
export function WorkflowMcpFields({
  config,
  choices,
  catalog,
  onChange,
}: {
  config: WorkflowAgentConfig;
  choices: WorkflowMcpChoice[];
  catalog?: WorkflowMcpCatalogStatus;
  onChange: (config: WorkflowAgentConfig) => void;
}) {
  const { t } = useTranslation();
  const [mcpPickerOpen, setMcpPickerOpen] = useState(false);
  const configuredMcpIds = new Set(config.mcps.map((mcp) => mcp.mcpId));
  const availableMcps = choices.filter(
    (mcp) => !configuredMcpIds.has(mcp.value),
  );
  const enabledMcpCount = config.mcps.filter((mcp) => mcp.enabled).length;
  /** Adds a new MCP in its enabled state, preserving configuration order. */
  function addMcp(mcpId: string): void {
    if (config.mcps.some((mcp) => mcp.mcpId === mcpId)) return;
    onChange({
      ...config,
      mcps: [...config.mcps, { mcpId, enabled: true }],
    });
    setMcpPickerOpen(false);
  }

  /** Updates only the enabled state of a configured MCP. */
  function setMcpEnabled(mcpId: string, enabled: boolean): void {
    onChange({
      ...config,
      mcps: config.mcps.map((mcp) =>
        mcp.mcpId === mcpId ? { ...mcp, enabled } : mcp,
      ),
    });
  }

  /** Removes a configured MCP without affecting the remaining selection order. */
  function removeMcp(mcpId: string): void {
    onChange({
      ...config,
      mcps: config.mcps.filter((mcp) => mcp.mcpId !== mcpId),
    });
  }

  return (
    <fieldset className="min-w-0 space-y-2">
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <legend className="min-w-0 text-[12.5px] font-medium text-foreground/90">
          {t("settings.workflow.field.mcps")}
        </legend>
        <div className="flex shrink-0 items-center gap-1.5">
          <span className="whitespace-nowrap text-[11px] tabular-nums text-muted-foreground">
            {t("settings.workflow.enabledMcpCount", {
              enabled: enabledMcpCount,
              total: config.mcps.length,
            })}
          </span>
          <Popover open={mcpPickerOpen} onOpenChange={setMcpPickerOpen}>
            <PopoverTrigger
              render={
                <Button
                  id="workflow-add-mcp"
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  disabled={
                    choices.length === 0 ||
                    catalog?.isLoading === true ||
                    catalog?.isError === true
                  }
                  aria-label={t("settings.workflow.addMcp")}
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
                  aria-label={t("settings.workflow.searchAvailableMcps")}
                  placeholder={t("settings.workflow.searchAvailableMcps")}
                  className="text-[13px]"
                />
                <CommandList className="max-h-60">
                  <CommandEmpty className="py-6 text-center text-[12px]">
                    {t("settings.workflow.noAvailableMcps")}
                  </CommandEmpty>
                  <CommandGroup>
                    {availableMcps.map((mcp) => (
                      <CommandItem
                        key={mcp.value}
                        aria-label={`${mcp.label} ${mcp.value}`}
                        value={`${mcp.label} ${mcp.value}`}
                        className="rounded-[6px] px-2.5 py-1.5"
                        onSelect={() => addMcp(mcp.value)}
                      >
                        <span className="min-w-0">
                          <OverflowText
                            text={mcp.label}
                            className="text-[12.5px]"
                          />
                          <OverflowText
                            text={mcp.value}
                            className="text-[11px] text-muted-foreground"
                          />
                          {mcp.unavailableReason && (
                            <span className="block text-[11px] text-destructive">
                              {t(
                                `settings.workflow.mcp.${mcp.unavailableReason}`,
                              )}
                            </span>
                          )}
                        </span>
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
        {t("settings.workflow.mcpAuthorizationHint")}
      </p>
      <div className="min-w-0 divide-y divide-border/60 overflow-hidden rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/45">
        {catalog?.isLoading && (
          <p
            role="status"
            className="px-3 py-2.5 text-[12px] text-muted-foreground"
          >
            {t("settings.workflow.mcp.loading")}
          </p>
        )}
        {catalog?.isError && (
          <div
            role="alert"
            className="space-y-1.5 bg-destructive/5 px-3 py-2.5 text-[12px]"
          >
            <p className="text-destructive">
              {t("settings.workflow.mcp.loadError")}
            </p>
            <Button
              type="button"
              variant="outline"
              size="xs"
              onClick={catalog.onRetry}
            >
              {t("settings.workflow.mcp.retry")}
            </Button>
          </div>
        )}
        {!catalog?.isLoading && !catalog?.isError && choices.length === 0 && (
          <p className="px-3 py-2.5 text-[12px] text-muted-foreground">
            {t("settings.workflow.mcp.installHint")}
          </p>
        )}
        {config.mcps.map((configuredMcp) => {
          const installed = choices.find(
            (candidate) => candidate.value === configuredMcp.mcpId,
          );
          const mcp = installed ?? {
            value: configuredMcp.mcpId,
            label: configuredMcp.mcpId,
          };
          const reason =
            catalog?.isLoading || catalog?.isError
              ? undefined
              : (installed?.unavailableReason ??
                (installed === undefined ? "missing" : undefined));
          return (
            <div
              key={configuredMcp.mcpId}
              className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-2 px-3 py-2"
            >
              <div className="min-w-0">
                <OverflowText
                  text={mcp.label}
                  className="text-[12.5px] font-medium text-foreground"
                />
                <OverflowText
                  text={mcp.value}
                  className="text-[11px] text-muted-foreground"
                />
                {reason && (
                  <span className="block text-[11px] text-destructive">
                    {t(`settings.workflow.mcp.${reason}`)}
                  </span>
                )}
              </div>
              <Switch
                size="sm"
                className={WORKFLOW_SWITCH_CLASS}
                checked={configuredMcp.enabled}
                aria-label={t("settings.workflow.toggleMcp", {
                  name: mcp.label,
                })}
                onCheckedChange={(enabled) =>
                  setMcpEnabled(configuredMcp.mcpId, enabled)
                }
              />
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                className="shrink-0 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                aria-label={t("settings.workflow.removeMcp", {
                  name: mcp.label,
                })}
                onClick={() => removeMcp(configuredMcp.mcpId)}
              >
                <IconTrash className="size-3.5" />
              </Button>
            </div>
          );
        })}
        {config.mcps.length === 0 && (
          <p className="px-3 py-3 text-[12px] text-muted-foreground">
            {t("settings.workflow.noConfiguredMcps")}
          </p>
        )}
      </div>
    </fieldset>
  );
}

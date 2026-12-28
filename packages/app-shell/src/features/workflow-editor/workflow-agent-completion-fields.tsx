import { useState } from "react";
import { useTranslation } from "react-i18next";
import { IconPlus, IconTrash } from "@tabler/icons-react";
import { Button, Input, Label, Switch } from "@ora/ui";
import {
  WORKFLOW_FIELD_ERROR_CLASS,
  WORKFLOW_FIELD_HELPER_CLASS,
  WORKFLOW_SWITCH_CLASS,
  WorkflowAddItemButton,
} from "./workflow-form-fields";
import {
  WORKFLOW_AGENT_COMPLETION_MAX_FILES,
  WORKFLOW_AGENT_COMPLETION_MAX_PATH_BYTES,
  workflowAgentChecklistIssue,
  workflowAgentConfigVersion,
  workflowAgentCompletionPathIssue,
  type WorkflowAgentCompletionFile,
  type WorkflowAgentConfig,
} from "@ora/workflow-mock";
import {
  mergeAgentCompletionFiles,
  withoutAgentChecklist,
} from "./workflow-agent-completion-declaration";

/** Narrows one stored completion row without trusting malformed imported data. */
function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Edits an Agent node's completion file declarations.
 *
 * The first added file writes `schemaVersion: 4` together with the declaration, because the
 * backend refuses `completion` on version 3 instead of silently ignoring it. Removing the last
 * declaration clears the field and returns the node to version 3 so it stays publishable to Cloud.
 * Path validity is the backend's decision; the editor keeps the author's text so a rejected graph
 * can still be corrected instead of dropping the entry.
 */
export function WorkflowAgentCompletionFields({
  config,
  inContainer = false,
  onChange,
}: {
  config: WorkflowAgentConfig;
  inContainer?: boolean;
  onChange: (config: WorkflowAgentConfig) => void;
}) {
  const { t } = useTranslation();
  // Imported graphs can carry null or primitive rows. Keep them in place for validation and
  // display them as empty rows; only an explicit edit turns one into a file object.
  const files: unknown[] = Array.isArray(config.completion?.files)
    ? config.completion.files
    : [];
  // An empty row is valid while the author is typing; show its error after the first blur, while
  // every non-empty invalid path is explained immediately.
  const [touched, setTouched] = useState<ReadonlySet<number>>(new Set());
  const checklistEnabled = isRecord(config.completion)
    ? config.completion.checklist === true
    : false;
  const rawChecklist = isRecord(config.completion)
    ? config.completion.checklist
    : undefined;
  // The runtime checklist is v1-only for a root interactive Agent with an explicit agent signal.
  const checklistUnavailableReason =
    config.interactive !== true
      ? "nonInteractive"
      : inContainer
        ? "container"
        : config.completionSignal === "end_turn"
          ? "endTurn"
          : null;
  const checklistInvalid =
    rawChecklist !== undefined &&
    (rawChecklist !== true ||
      workflowAgentChecklistIssue(config, inContainer ? "loop" : "root") !==
        null);

  /** Writes the whole declaration, including the version its presence requires. */
  function commit(next: unknown[]): void {
    const completion = mergeAgentCompletionFiles(config.completion, next);
    onChange({
      ...config,
      // Removing the last file may not downgrade a node that still carries the completion policy.
      schemaVersion: workflowAgentConfigVersion(
        { ...config, completion },
        inContainer,
      ),
      completion,
    });
  }

  /** Enables or disables the runtime checklist while keeping the rest of the declaration. */
  function updateChecklist(enabled: boolean): void {
    if (enabled) {
      const next: WorkflowAgentConfig = {
        ...config,
        // Enabling requires an explicit agent completion signal and schemaVersion 10.
        completionSignal: "agent",
        completion: {
          ...(isRecord(config.completion) ? config.completion : {}),
          checklist: true,
        },
      };
      onChange({
        ...next,
        schemaVersion: workflowAgentConfigVersion(next, inContainer),
      });
      return;
    }
    const completion = withoutAgentChecklist(config.completion);
    const next: WorkflowAgentConfig = { ...config };
    if (completion === undefined) {
      delete next.completion;
    } else {
      next.completion = completion;
    }
    onChange({
      ...next,
      schemaVersion: workflowAgentConfigVersion(next, inContainer),
    });
  }

  /** Forgets per-row touch state after the row indexes change. */
  function resetTouched(): void {
    setTouched(new Set());
  }

  /**
   * Replaces one file while keeping the declaration's order.
   *
   * A malformed row is replaced with a fresh object for this explicit edit; spreading a string or
   * number would create numeric pseudo-properties instead of correcting the declaration.
   */
  function updateFile(
    index: number,
    patch: Partial<WorkflowAgentCompletionFile>,
  ): void {
    commit(
      files.map((file, current) =>
        current === index
          ? { ...(isRecord(file) ? file : {}), ...patch }
          : file,
      ),
    );
  }

  return (
    <fieldset className="min-w-0 space-y-2">
      <div className="flex items-center justify-between gap-2">
        <legend className="text-[12.5px] font-medium text-foreground/90">
          {t("settings.workflow.field.completionFiles")}
        </legend>
        <span className="text-[11px] tabular-nums text-muted-foreground">
          {t("settings.workflow.completion.count", {
            count: files.length,
            max: WORKFLOW_AGENT_COMPLETION_MAX_FILES,
          })}
        </span>
      </div>
      <p
        id="workflow-agent-completion-hint"
        className={WORKFLOW_FIELD_HELPER_CLASS}
      >
        {t("settings.workflow.completion.hint")}
      </p>
      <div className="space-y-1 rounded-md border border-border px-2.5 py-2">
        <div className="flex items-center justify-between gap-3">
          <Label
            htmlFor="workflow-agent-completion-checklist"
            className="text-[11px]"
          >
            {t("settings.workflow.completion.checklist.toggle")}
          </Label>
          <Switch
            id="workflow-agent-completion-checklist"
            size="sm"
            className="shrink-0 data-checked:bg-blue-600 hover:data-checked:bg-blue-700"
            checked={checklistEnabled}
            // An unsupported node cannot enable the checklist, but an imported invalid
            // configuration may still be turned off so the author can repair it.
            disabled={!checklistEnabled && checklistUnavailableReason !== null}
            onCheckedChange={(checked) => updateChecklist(checked === true)}
          />
        </div>
        <p
          id="workflow-agent-completion-checklist-hint"
          className="text-[10px] leading-relaxed text-muted-foreground"
        >
          {checklistUnavailableReason !== null
            ? t(
                `settings.workflow.completion.checklist.unavailable.${checklistUnavailableReason}`,
              )
            : t("settings.workflow.completion.checklist.hint")}
        </p>
        {rawChecklist !== undefined && rawChecklist !== true && (
          <p
            role="alert"
            className="text-[10px] leading-relaxed text-destructive"
          >
            {t("settings.workflow.completion.checklist.invalidValue")}
          </p>
        )}
        {rawChecklist === true && checklistInvalid && (
          <p
            role="alert"
            className="text-[10px] leading-relaxed text-destructive"
          >
            {t("settings.workflow.completion.checklist.invalid")}
          </p>
        )}
      </div>
      <div className="min-w-0 divide-y divide-border/60 overflow-hidden rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)]/45">
        {files.map((file, index) => {
          const malformed = !isRecord(file) || typeof file.path !== "string";
          const path =
            isRecord(file) && typeof file.path === "string" ? file.path : "";
          const issue = workflowAgentCompletionPathIssue(path);
          const showIssue =
            issue !== null && (malformed || path !== "" || touched.has(index));
          const errorId = `workflow-agent-completion-error-${index}`;
          return (
            <div
              key={index}
              className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-2 px-2.5 py-2"
            >
              <div className="min-w-0 space-y-1">
                <Input
                  className="h-8 min-w-0 bg-background text-[12.5px]"
                  value={path}
                  aria-label={t("settings.workflow.completion.path", {
                    index: index + 1,
                  })}
                  aria-invalid={showIssue}
                  aria-describedby={
                    showIssue
                      ? `workflow-agent-completion-hint ${errorId}`
                      : "workflow-agent-completion-hint"
                  }
                  placeholder={t(
                    "settings.workflow.completion.pathPlaceholder",
                  )}
                  onBlur={() =>
                    setTouched((previous) => new Set(previous).add(index))
                  }
                  onChange={(event) =>
                    updateFile(index, { path: event.target.value })
                  }
                />
                {showIssue && (
                  <p
                    id={errorId}
                    role="alert"
                    className={WORKFLOW_FIELD_ERROR_CLASS}
                  >
                    {t(`settings.workflow.completion.pathIssue.${issue}`, {
                      max: WORKFLOW_AGENT_COMPLETION_MAX_PATH_BYTES,
                    })}
                  </p>
                )}
              </div>
              <label className="flex shrink-0 cursor-pointer items-center gap-1.5 text-[11.5px] text-muted-foreground">
                <Switch
                  size="sm"
                  className={WORKFLOW_SWITCH_CLASS}
                  checked={isRecord(file) && file.mustChange === true}
                  aria-label={t("settings.workflow.completion.mustChange", {
                    index: index + 1,
                  })}
                  onCheckedChange={(checked) =>
                    updateFile(index, { mustChange: checked })
                  }
                />
                {t("settings.workflow.completion.mustChangeLabel")}
              </label>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                className="shrink-0 text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                aria-label={t("settings.workflow.completion.remove", {
                  index: index + 1,
                })}
                onClick={() => {
                  resetTouched();
                  commit(files.filter((_, current) => current !== index));
                }}
              >
                <IconTrash className="size-3.5" />
              </Button>
            </div>
          );
        })}
        {files.length === 0 && (
          <p className="px-3 py-3 text-[12px] text-muted-foreground">
            {t("settings.workflow.completion.empty")}
          </p>
        )}
      </div>
      <WorkflowAddItemButton
        disabled={files.length >= WORKFLOW_AGENT_COMPLETION_MAX_FILES}
        onClick={() => commit([...files, { path: "" }])}
      >
        <IconPlus className="size-3.5" />
        {t("settings.workflow.completion.add")}
      </WorkflowAddItemButton>
    </fieldset>
  );
}

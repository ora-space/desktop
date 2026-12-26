import { useEffect, useId, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  IconPlayerPlay,
  IconPlayerStop,
  IconRefresh,
  IconSparkles,
} from "@tabler/icons-react";
import type {
  DryRunWorkflowScriptResponse,
  ScriptDryRunFieldStatus,
  ScriptDryRunStatus,
} from "@ora/contracts";
import type {
  WorkflowScriptConfig,
  WorkflowScriptOutputField,
  WorkflowVariableValueType,
} from "@ora/workflow-mock";
import {
  Button,
  Label,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Textarea,
} from "@ora/ui";
import { useOptionalContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";

export interface ScriptDryRunWorkspaceOption {
  id: string;
  label: string;
}

const TEMPORARY_WORKSPACE_VALUE = "__temporary_cwd__";

interface ScriptDryRunPanelProps {
  workflowId?: string;
  config: WorkflowScriptConfig;
  workspaces?: readonly ScriptDryRunWorkspaceOption[];
  onSyncOutputs: (outputs: WorkflowScriptOutputField[]) => void;
}

/** Builds a default JSON mock-inputs template matching the node's declared input names. */
function buildMockInputsTemplate(config: WorkflowScriptConfig): string {
  const template: Record<string, string> = {};
  for (const input of config.inputs) {
    const trimmed = input.name.trim();
    if (trimmed.length > 0 && !(trimmed in template)) {
      template[trimmed] = "";
    }
  }
  return JSON.stringify(template, null, 2);
}

/** Creates a unique id with a millisecond issue timestamp for dry-run correlation and pruning. */
function createDryRunId(): string {
  const issuedAt = Date.now();
  if (
    typeof crypto !== "undefined" &&
    typeof crypto.randomUUID === "function"
  ) {
    return `dry-run-${issuedAt}-${crypto.randomUUID()}`;
  }
  return `dry-run-${issuedAt}-${Math.random().toString(16).slice(2)}`;
}

/** Returns whether raw text parses as a plain JSON object suitable for `mockInputs`. */
function isValidMockInputsObject(raw: string): boolean {
  const trimmed = raw.trim();
  if (trimmed === "") return true;
  try {
    const parsed: unknown = JSON.parse(trimmed);
    return (
      typeof parsed === "object" && parsed !== null && !Array.isArray(parsed)
    );
  } catch {
    return false;
  }
}

function statusBadgeStyle(status: ScriptDryRunStatus): string {
  switch (status) {
    case "succeeded":
      return "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300";
    case "schema_mismatch":
      return "bg-amber-500/15 text-amber-700 dark:text-amber-300";
    case "cancelled":
      return "bg-muted text-muted-foreground";
    case "timed_out":
    case "failed":
      return "bg-destructive/15 text-destructive";
  }
}

function fieldStatusStyle(status: ScriptDryRunFieldStatus): string {
  switch (status) {
    case "matched":
      return "text-emerald-700 dark:text-emerald-300";
    case "extra":
      return "text-sky-700 dark:text-sky-300";
    case "missing":
    case "type_mismatch":
      return "text-amber-700 dark:text-amber-300";
  }
}

/** Stateless single-node mock dry-run and output Schema sync panel for `script` nodes. */
export function ScriptDryRunPanel({
  workflowId,
  config,
  workspaces = [],
  onSyncOutputs,
}: ScriptDryRunPanelProps) {
  const { t } = useTranslation();
  const client = useOptionalContractsClient();
  const workspaceSelectId = useId();
  const [selectedWorkspaceId, setSelectedWorkspaceId] = useState<string>(
    TEMPORARY_WORKSPACE_VALUE,
  );
  const [mockInputsDraft, setMockInputsDraft] = useState<string | null>(null);
  const [runningClient, setRunningClient] = useState<typeof client>(null);
  const [resultState, setResultState] = useState<{
    revision: number;
    response: DryRunWorkflowScriptResponse;
  } | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [syncNotice, setSyncNotice] = useState<string | null>(null);

  const activeDryRunIdRef = useRef<string | null>(null);
  const requestSeqRef = useRef(0);

  const defaultTemplate = useMemo(
    () => buildMockInputsTemplate(config),
    [config],
  );
  const mockInputsText = mockInputsDraft ?? defaultTemplate;
  const result = resultState?.response ?? null;
  const running = runningClient !== null && runningClient === client;

  const requiresWorkspace =
    config.source.kind === "workspaceFile" ||
    Boolean(config.workingDir && config.workingDir.trim().length > 0);
  const resolvedWorkspaceId =
    selectedWorkspaceId !== TEMPORARY_WORKSPACE_VALUE &&
    workspaces.some((item) => item.id === selectedWorkspaceId)
      ? selectedWorkspaceId
      : undefined;

  const scriptConfig = JSON.stringify(config);
  const draftKey = JSON.stringify([
    scriptConfig,
    mockInputsText,
    resolvedWorkspaceId,
  ]);
  const [draft, setDraft] = useState({ key: draftKey, revision: 0 });
  // A result stays stale even if the author later restores the same inputs or settings.
  if (draft.key !== draftKey) {
    setDraft({ key: draftKey, revision: draft.revision + 1 });
  }
  const canSyncResult = !running && resultState?.revision === draft.revision;

  // Cancel any in-flight dry-run when switching nodes or unmounting the inspector so a
  // background process never leaks and stale responses never overwrite another node's view.
  useEffect(() => {
    return () => {
      requestSeqRef.current += 1;
      const inFlightId = activeDryRunIdRef.current;
      activeDryRunIdRef.current = null;
      if (inFlightId !== null && client !== null) {
        void client.workflowRun
          .cancelScriptDryRun({ dryRunId: inFlightId })
          .catch(() => {});
      }
    };
  }, [client]);

  const syncableFields = useMemo(
    () =>
      (result?.schemaValidation.fields ?? []).filter(
        (field) =>
          (field.status === "extra" || field.status === "type_mismatch") &&
          field.syncable &&
          field.inferredType !== null,
      ),
    [result],
  );
  const skippedFields = useMemo(
    () =>
      (result?.schemaValidation.fields ?? []).filter(
        (field) => field.status === "extra" && !field.syncable,
      ),
    [result],
  );

  async function handleRun() {
    if (client === null || activeDryRunIdRef.current !== null) return;
    setSyncNotice(null);
    setErrorMessage(null);

    if (!isValidMockInputsObject(mockInputsText)) {
      setErrorMessage(t("settings.workflow.script.dryRunInvalidInputsJson"));
      return;
    }

    const dryRunId = createDryRunId();
    const seq = requestSeqRef.current + 1;
    requestSeqRef.current = seq;
    activeDryRunIdRef.current = dryRunId;
    setRunningClient(client);

    try {
      const response = await client.workflowRun.dryRunScript({
        dryRunId,
        workflowId,
        workspaceId: resolvedWorkspaceId,
        scriptConfig,
        mockInputs: mockInputsText.trim() === "" ? "{}" : mockInputsText,
      });
      if (requestSeqRef.current !== seq) return;
      setResultState({ revision: draft.revision, response });
    } catch (error) {
      if (requestSeqRef.current !== seq) return;
      setErrorMessage(localizeContractError(error, t));
    } finally {
      if (activeDryRunIdRef.current === dryRunId) {
        activeDryRunIdRef.current = null;
      }
      if (requestSeqRef.current === seq) {
        setRunningClient(null);
      }
    }
  }

  async function handleStop() {
    const inFlightId = activeDryRunIdRef.current;
    if (client === null || inFlightId === null) return;
    try {
      await client.workflowRun.cancelScriptDryRun({ dryRunId: inFlightId });
    } catch {
      // Best-effort cancellation; the dryRunScript promise will still settle.
    }
  }

  function handleSyncOutputs() {
    if (!canSyncResult || syncableFields.length === 0) return;
    const typeChanges = new Map(
      syncableFields
        .filter((field) => field.status === "type_mismatch")
        .map((field) => [
          field.name,
          field.inferredType as WorkflowVariableValueType,
        ]),
    );
    const nextOutputs = config.outputs.map((field) => {
      const valueType = typeChanges.get(field.name.trim());
      return valueType === undefined ? field : { ...field, valueType };
    });
    for (const field of syncableFields) {
      if (field.status === "extra") {
        nextOutputs.push({
          name: field.name,
          valueType: field.inferredType as WorkflowVariableValueType,
        });
      }
    }
    onSyncOutputs(nextOutputs);

    const syncedText = t("settings.workflow.script.dryRunSyncedNotice", {
      count: syncableFields.length,
    });
    if (skippedFields.length > 0) {
      const skippedText = t("settings.workflow.script.dryRunSkippedNotice", {
        count: skippedFields.length,
        names: skippedFields.map((field) => field.name).join(", "),
      });
      setSyncNotice(`${syncedText} · ${skippedText}`);
    } else {
      setSyncNotice(syncedText);
    }
  }

  function statusLabel(status: ScriptDryRunStatus): string {
    switch (status) {
      case "succeeded":
        return t("settings.workflow.script.dryRunStatusSucceeded");
      case "schema_mismatch":
        return t("settings.workflow.script.dryRunStatusSchemaMismatch");
      case "failed":
        return t("settings.workflow.script.dryRunStatusFailed");
      case "timed_out":
        return t("settings.workflow.script.dryRunStatusTimedOut");
      case "cancelled":
        return t("settings.workflow.script.dryRunStatusCancelled");
    }
  }

  function fieldStatusLabel(status: ScriptDryRunFieldStatus): string {
    switch (status) {
      case "matched":
        return t("settings.workflow.script.dryRunFieldMatched");
      case "missing":
        return t("settings.workflow.script.dryRunFieldMissing");
      case "type_mismatch":
        return t("settings.workflow.script.dryRunFieldTypeMismatch");
      case "extra":
        return t("settings.workflow.script.dryRunFieldExtra");
    }
  }

  return (
    <div className="space-y-3.5 rounded-[var(--wf-radius-card)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] p-3.5">
      <div className="flex items-center justify-between gap-2">
        <Label className="text-[12.5px] font-semibold text-foreground">
          {t("settings.workflow.script.dryRunTitle")}
        </Label>
        <div className="flex items-center gap-1.5">
          {running ? (
            <Button
              type="button"
              variant="destructive"
              size="sm"
              className="h-7 gap-1 px-2.5 text-[12px]"
              onClick={() => void handleStop()}
            >
              <IconPlayerStop className="size-3.5" />
              {t("settings.workflow.script.dryRunStop")}
            </Button>
          ) : (
            <Button
              type="button"
              variant="default"
              size="sm"
              className="h-7 gap-1 px-2.5 text-[12px]"
              disabled={
                client === null ||
                (requiresWorkspace && resolvedWorkspaceId === undefined)
              }
              onClick={() => void handleRun()}
            >
              <IconPlayerPlay className="size-3.5" />
              {t("settings.workflow.script.dryRunRun")}
            </Button>
          )}
        </div>
      </div>

      {/* Optional workspace selector */}
      <div className="space-y-1.5">
        <Label
          htmlFor={workspaceSelectId}
          className="text-[12px] font-medium text-muted-foreground"
        >
          {t("settings.workflow.script.dryRunWorkspace")}
        </Label>
        <Select
          value={resolvedWorkspaceId ?? TEMPORARY_WORKSPACE_VALUE}
          onValueChange={(value) => {
            if (value !== null) setSelectedWorkspaceId(value);
          }}
        >
          <SelectTrigger
            id={workspaceSelectId}
            className="h-8 w-full bg-background"
          >
            <SelectValue>
              {resolvedWorkspaceId === undefined
                ? t("settings.workflow.script.dryRunTemporaryDirectory")
                : workspaces.find(
                    (workspace) => workspace.id === resolvedWorkspaceId,
                  )?.label}
            </SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={TEMPORARY_WORKSPACE_VALUE}>
              {t("settings.workflow.script.dryRunTemporaryDirectory")}
            </SelectItem>
            {workspaces.map((workspace) => (
              <SelectItem key={workspace.id} value={workspace.id}>
                {workspace.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {requiresWorkspace && resolvedWorkspaceId === undefined ? (
          <p className="text-[11.5px] leading-[1.45] text-amber-700 dark:text-amber-300">
            {t("settings.workflow.script.dryRunWorkspaceRequired")}
          </p>
        ) : null}
      </div>

      {/* Mock JSON inputs */}
      <div className="space-y-1.5">
        <div className="flex items-center justify-between gap-2">
          <Label className="text-[12px] font-medium text-muted-foreground">
            {t("settings.workflow.script.dryRunMockInputs")}
          </Label>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            className="gap-1 text-[11.5px] text-muted-foreground hover:text-foreground"
            onClick={() => setMockInputsDraft(defaultTemplate)}
          >
            <IconRefresh className="size-3" />
            {t("settings.workflow.script.dryRunResetInputs")}
          </Button>
        </div>
        <Textarea
          aria-label={t("settings.workflow.script.dryRunMockInputs")}
          value={mockInputsText}
          onChange={(event) => setMockInputsDraft(event.target.value)}
          rows={4}
          spellCheck={false}
          className="bg-background font-mono text-[12px] leading-5"
        />
      </div>

      {running ? (
        <p className="text-[12px] text-muted-foreground">
          {t("settings.workflow.script.dryRunRunning")}
        </p>
      ) : null}

      {errorMessage !== null ? (
        <p
          role="alert"
          className="rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/10 px-3 py-2 text-[12px] leading-5 text-destructive"
        >
          {errorMessage}
        </p>
      ) : null}

      {result !== null ? (
        <div className="space-y-3 border-t border-border/60 pt-3">
          {/* Status + exitCode + duration */}
          <div className="flex flex-wrap items-center gap-2 text-[11.5px]">
            <span
              className={`rounded-[var(--wf-radius-chip)] px-2 py-0.5 font-medium ${statusBadgeStyle(result.status)}`}
            >
              {statusLabel(result.status)}
            </span>
            {result.exitCode !== null ? (
              <span className="font-mono tabular-nums text-muted-foreground">
                {t("settings.workflow.script.dryRunExitCode")}:{" "}
                {result.exitCode}
              </span>
            ) : null}
            <span className="font-mono tabular-nums text-muted-foreground">
              {t("settings.workflow.script.dryRunDuration")}:{" "}
              {String(result.durationMs)} ms
            </span>
          </div>

          {result.failureMessage !== null ? (
            <p className="rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/5 px-2.5 py-2 font-mono text-[11.5px] leading-4 text-destructive">
              {result.failureMessage}
            </p>
          ) : null}

          {/* stdout */}
          {result.stdout.length > 0 ? (
            <div className="space-y-1">
              <Label className="text-[11.5px] text-muted-foreground">
                {t("settings.workflow.script.dryRunStdout")}
                {result.stdoutTruncated
                  ? t("settings.workflow.script.dryRunTruncated")
                  : ""}
              </Label>
              <pre className="max-h-32 overflow-auto rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-background p-2.5 font-mono text-[11.5px] leading-4 whitespace-pre-wrap break-all">
                {result.stdout}
              </pre>
            </div>
          ) : null}

          {/* stderr */}
          {result.stderr.length > 0 ? (
            <div className="space-y-1">
              <Label className="text-[11.5px] text-muted-foreground">
                {t("settings.workflow.script.dryRunStderr")}
                {result.stderrTruncated
                  ? t("settings.workflow.script.dryRunTruncated")
                  : ""}
              </Label>
              <pre className="max-h-32 overflow-auto rounded-[var(--wf-radius-control)] border border-destructive/25 bg-background p-2.5 font-mono text-[11.5px] leading-4 text-destructive whitespace-pre-wrap break-all">
                {result.stderr}
              </pre>
            </div>
          ) : null}

          {/* Raw ORA_OUTPUT_FILE JSON */}
          {result.rawOutput !== null ? (
            <div className="space-y-1">
              <Label className="text-[11.5px] text-muted-foreground">
                {t("settings.workflow.script.dryRunRawOutput")}
              </Label>
              <pre className="max-h-40 overflow-auto rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-background p-2.5 font-mono text-[11.5px] leading-4 whitespace-pre-wrap break-all">
                {result.rawOutput}
              </pre>
            </div>
          ) : null}

          {/* Schema comparison & one-click sync */}
          <div className="space-y-2">
            <div className="flex items-center justify-between gap-2">
              <Label className="text-[12px] font-medium">
                {t("settings.workflow.script.dryRunSchemaCheck")}
              </Label>
              <span className="text-[11.5px] text-muted-foreground">
                {result.schemaValidation.status === "valid"
                  ? t("settings.workflow.script.dryRunSchemaValid")
                  : result.schemaValidation.status === "invalid"
                    ? t("settings.workflow.script.dryRunSchemaInvalid")
                    : t("settings.workflow.script.dryRunSchemaNotDeclared")}
              </span>
            </div>

            {result.schemaValidation.fields.length > 0 ? (
              <div className="divide-y divide-border/60 rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-background text-[11.5px]">
                {result.schemaValidation.fields.map((field) => (
                  <div
                    key={field.name}
                    className="flex flex-wrap items-center justify-between gap-1.5 px-2.5 py-1.5"
                  >
                    <span className="font-mono font-medium">{field.name}</span>
                    <div className="flex items-center gap-2">
                      <span className="font-mono text-muted-foreground">
                        {field.declaredType ?? "—"} →{" "}
                        {field.inferredType ?? "—"}
                      </span>
                      <span className={fieldStatusStyle(field.status)}>
                        {fieldStatusLabel(field.status)}
                      </span>
                      {field.skipReason !== null ? (
                        <span className="text-muted-foreground">
                          {field.skipReason}
                        </span>
                      ) : null}
                    </div>
                  </div>
                ))}
              </div>
            ) : null}

            {syncableFields.length > 0 ? (
              <Button
                type="button"
                variant="secondary"
                size="sm"
                className="h-8 w-full gap-1.5 text-[12px]"
                disabled={!canSyncResult}
                onClick={handleSyncOutputs}
              >
                <IconSparkles className="size-3.5" />
                {t("settings.workflow.script.dryRunSyncOutputs")}
              </Button>
            ) : null}

            {syncNotice !== null ? (
              <p className="text-[11.5px] leading-[1.45] text-emerald-700 dark:text-emerald-300">
                {syncNotice}
              </p>
            ) : null}
            {syncNotice === null &&
            syncableFields.length > 0 &&
            resultState?.revision !== draft.revision ? (
              <p className="text-[11.5px] leading-[1.45] text-muted-foreground">
                {t("settings.workflow.script.dryRunStaleResult")}
              </p>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}

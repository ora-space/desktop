import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import {
  type PreviewWorkflowRunResumeResponse,
  RemoteContractError,
  type ResumeRollbackMode,
  type WorktreeHolder,
} from "@ora/contracts";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Button,
  Checkbox,
  RadioGroup,
  RadioGroupItem,
  Spinner,
} from "@ora/ui";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import {
  ambiguityBlockingReasons,
  ambiguityNodeIds,
  openEditorForAmbiguity,
} from "./skill-ambiguity-navigation";
import {
  usePreviewWorkflowRunResume,
  useResumeWorkflowRun,
} from "../../state/data/workflow-runs";
import { useSkills } from "../../state/hooks/use-skills";
import { rollbackUnavailableReasonText } from "./resume-rollback";
import { ScriptConfirmationDialog } from "./script-confirmation-dialog";
import { frozenLocalSkillRecovery } from "./stale-local-skill-recovery";
import { WorktreeHolderLinks } from "./worktree-holder-links";

interface ResumeRunDialogProps {
  open: boolean;
  runId: string;
  workflowId: string;
  onOpenChange: (open: boolean) => void;
  onResumed: (activePrompt: boolean) => void;
  onRecoveryAvailable?: (
    checkpoint: string,
    error: string,
    openPrompt: boolean,
  ) => void;
}

const SNAPSHOT_REASON_KEYS = {
  node_missing: "workflowRun.resume.snapshotReason.node_missing",
  node_type_changed: "workflowRun.resume.snapshotReason.node_type_changed",
  failure_route_removed:
    "workflowRun.resume.snapshotReason.failure_route_removed",
  start_node_changed: "workflowRun.resume.snapshotReason.start_node_changed",
  start_variables_changed:
    "workflowRun.resume.snapshotReason.start_variables_changed",
  variable_type_changed:
    "workflowRun.resume.snapshotReason.variable_type_changed",
  variable_missing: "workflowRun.resume.snapshotReason.variable_missing",
  failed_handled_requires_v3:
    "workflowRun.resume.snapshotReason.failed_handled_requires_v3",
  snapshot_resume_changed:
    "workflowRun.resume.snapshotReason.snapshot_resume_changed",
} as const;

/** Confirms how to treat the worktree before resuming a failed or cancelled run. */
export function ResumeRunDialog({
  open,
  runId,
  workflowId,
  onOpenChange,
  onResumed,
  onRecoveryAvailable,
}: ResumeRunDialogProps) {
  const { t } = useTranslation();
  const client = useContractsClient();
  const preview = usePreviewWorkflowRunResume();
  const resume = useResumeWorkflowRun();
  const skillsQuery = useSkills(false);
  const [rollback, setRollback] = useState<ResumeRollbackMode>("keep");
  const [usePublished, setUsePublished] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busyHolders, setBusyHolders] = useState<WorktreeHolder[]>([]);
  const [editorNodeIds, setEditorNodeIds] = useState<string[] | null>(null);
  const [inspecting, setInspecting] = useState(false);
  const activeAttempt = useRef<AbortController | null>(null);
  const [scriptConfirmOpen, setScriptConfirmOpen] = useState(false);
  const [scriptReviewAttempt, setScriptReviewAttempt] = useState(0);
  const [seedKey, setSeedKey] = useState<string | null>(null);
  const previewMutate = preview.mutate;
  const previewReset = preview.reset;
  const nextSeedKey = open ? runId : null;
  if (nextSeedKey !== null && nextSeedKey !== seedKey) {
    setSeedKey(nextSeedKey);
    setRollback("keep");
    setUsePublished(false);
    setError(null);
    setBusyHolders([]);
    setEditorNodeIds(null);
    setInspecting(false);
    setScriptConfirmOpen(false);
  }
  if (!open && seedKey !== null) {
    setSeedKey(null);
  }

  useEffect(() => {
    if (!open) {
      return;
    }
    previewReset();
    previewMutate({ runId });
    return () => {
      activeAttempt.current?.abort();
      activeAttempt.current = null;
    };
  }, [open, runId, previewMutate, previewReset]);

  const previewData = preview.data;
  const fileConfirmation = rollback === "node_files"
    ? previewData?.nodeFilesConfirmation
    : rollback === "checkpoint"
    ? previewData?.checkpointConfirmation
    : undefined;
  const checkpointReason = previewData?.checkpointUnbackedPath
    ? t("workflowRun.resume.backupFailure", {
      path: previewData.checkpointUnbackedPath,
      reason: t("workflowRun.resume.backupReason.unsupported_path"),
    })
    : rollbackUnavailableReasonText(
      previewData?.checkpointUnavailableReason,
      t,
    );
  const nodeFilesReason = previewData?.nodeFilesUnbackedPath
    ? t("workflowRun.resume.backupFailure", {
      path: previewData.nodeFilesUnbackedPath,
      reason: t("workflowRun.resume.backupReason.unsupported_path"),
    })
    : rollbackUnavailableReasonText(previewData?.nodeFilesUnavailableReason, t);

  /** Submits the chosen rollback mode and closes only after the run actually resumes. */
  async function confirm(
    scriptConfirmationFingerprint?: string,
  ): Promise<void> {
    setError(null);
    setBusyHolders([]);
    setEditorNodeIds(null);
    activeAttempt.current?.abort();
    const controller = new AbortController();
    activeAttempt.current = controller;
    const snapshotId = usePublished && previewData?.publishedSnapshotId != null
      ? previewData.publishedSnapshotId
      : (previewData?.currentSnapshotId ?? null);
    try {
      await resume.mutateAsync({
        runId,
        rollback,
        ...(fileConfirmation
          ? { rollbackConfirmation: fileConfirmation.confirmation }
          : {}),
        ...(scriptConfirmationFingerprint
          ? { scriptConfirmationFingerprint }
          : {}),
        ...(usePublished && previewData?.publishedSnapshotId != null
          ? { snapshotId: previewData.publishedSnapshotId }
          : {}),
      });
      onResumed(!controller.signal.aborted);
      if (controller.signal.aborted) return;
      onOpenChange(false);
    } catch (cause) {
      if (
        cause instanceof RemoteContractError &&
        "preRollbackCheckpoint" in cause.payload.params &&
        typeof cause.payload.params.preRollbackCheckpoint === "string" &&
        onRecoveryAvailable
      ) {
        // A response can arrive after the user has closed or left the dialog. Preserve
        // the recovery notice for that run without opening a prompt on the new surface.
        const openPrompt = !controller.signal.aborted;
        const refusal =
          cause.payload.code === "workflow_snapshot_incompatible_with_resume"
            ? (snapshotReasonText(cause.payload.params.reason, t) ??
              localizeContractError(cause, t))
            : localizeContractError(cause, t);
        onRecoveryAvailable(
          cause.payload.params.preRollbackCheckpoint,
          refusal,
          openPrompt,
        );
        if (openPrompt) {
          setScriptConfirmOpen(false);
          onOpenChange(false);
        }
        return;
      }
      if (controller.signal.aborted) return;
      if (
        cause instanceof RemoteContractError &&
        cause.payload.code === "workspace_busy"
      ) {
        setBusyHolders(cause.payload.params.holders);
      }
      if (
        cause instanceof RemoteContractError &&
        cause.code === "workflow_script_origin_blocked"
      ) {
        setScriptReviewAttempt((attempt) => attempt + 1);
        setScriptConfirmOpen(true);
        return;
      }
      if (
        cause instanceof RemoteContractError &&
        cause.payload.code === "workflow_skill_ambiguous"
      ) {
        setInspecting(true);
        const fallbackNode = cause.payload.params.nodeId;
        let ids = [fallbackNode];
        const reasons = [
          localizeContractError(cause, t),
          t("workflowRun.disambiguation.resumeEditorRequired"),
        ];
        try {
          const inspection = await client.workflowRun.inspectSkillAmbiguities(
            { workflowId, snapshotId },
            { signal: controller.signal },
          );
          ids = [...new Set([fallbackNode, ...ambiguityNodeIds(inspection)])];
          reasons.push(...ambiguityBlockingReasons(inspection, t));
        } catch {
          // The original preflight error still identifies a node when the scan fails.
        }
        if (controller.signal.aborted) return;
        setEditorNodeIds(ids);
        setError(reasons.join("\n"));
        return;
      }
      if (
        cause instanceof RemoteContractError &&
        cause.payload.code === "workflow_skill_not_found" &&
        cause.payload.params.localSkillName !== undefined
      ) {
        const catalog = await skillsQuery.refetch();
        if (controller.signal.aborted) return;
        const skills =
          catalog.error === null
            ? (catalog.data?.skills ?? [])
            : (skillsQuery.data ?? []);
        const recovery = frozenLocalSkillRecovery(
          cause.payload.params.skillId,
          cause.payload.params.localSkillName,
          skills,
        );
        if (recovery === "reimport-to-continue") {
          setEditorNodeIds(null);
          setError(
            [
              localizeContractError(cause, t),
              t("workflowRun.resume.localSkillReimportGuidance", {
                name: cause.payload.params.localSkillName,
              }),
            ].join("\n"),
          );
          return;
        }
        if (recovery === "read-failed") {
          setEditorNodeIds(null);
          setError(
            [
              localizeContractError(cause, t),
              t("workflowRun.resume.localSkillReadFailedGuidance", {
                name: cause.payload.params.localSkillName,
              }),
            ].join("\n"),
          );
          return;
        }
        // Frozen runs keep their exact Skill catalog IDs; a re-imported local Skill with another
        // ID is never switched in silently. Point the operator at the node to update.
        setEditorNodeIds([cause.payload.params.nodeId]);
        setError(
          [
            localizeContractError(cause, t),
            t("workflowRun.resume.localSkillGuidance"),
          ].join("\n"),
        );
        return;
      }
      if (
        cause instanceof RemoteContractError &&
        cause.payload.code === "workflow_snapshot_incompatible_with_resume" &&
        cause.payload.params.reason.startsWith("failure_route_removed:")
      ) {
        setError(snapshotReasonText(cause.payload.params.reason, t));
        return;
      }
      if (
        cause instanceof RemoteContractError &&
        cause.payload.code === "internal_error" &&
        cause.payload.params.unbackedPath
      ) {
        const reason = cause.payload.params.unbackedReason ??
          "verification_failed";
        setError(t("workflowRun.resume.backupFailure", {
          path: cause.payload.params.unbackedPath,
          reason: t(`workflowRun.resume.backupReason.${reason}`),
        }));
        setScriptConfirmOpen(false);
        return;
      }
      setError(localizeContractError(cause, t));
      if (
        cause instanceof RemoteContractError &&
        cause.payload.code === "workflow_run_not_resumable" &&
        rollback !== "keep"
      ) {
        setRollback("keep");
        previewMutate({ runId });
      }
    } finally {
      if (activeAttempt.current === controller) {
        activeAttempt.current = null;
        setInspecting(false);
      }
    }
  }

  if (scriptConfirmOpen) {
    return (
      <ScriptConfirmationDialog
        key={scriptReviewAttempt}
        open
        runId={runId}
        intent="resume"
        rollback={rollback}
        snapshotId={usePublished && previewData?.publishedSnapshotId != null
          ? previewData.publishedSnapshotId
          : undefined}
        onOpenChange={setScriptConfirmOpen}
        onConfirmed={confirm}
      />
    );
  }

  return (
    <AlertDialog open={open} onOpenChange={onOpenChange}>
      <AlertDialogContent className="sm:max-w-lg">
        <AlertDialogHeader>
          <AlertDialogTitle>{t("workflowRun.resume.title")}</AlertDialogTitle>
          <AlertDialogDescription>
            {t("workflowRun.resume.description")}
          </AlertDialogDescription>
        </AlertDialogHeader>

        {preview.isPending
          ? (
            <p className="mt-2 text-xs text-muted-foreground" role="status">
              {t("workflowRun.resume.loadingPreview")}
            </p>
          )
          : null}
        {preview.isError
          ? (
            <p className="mt-2 text-xs text-destructive" role="alert">
              {t("workflowRun.resume.previewFailed")}
            </p>
          )
          : null}

        {previewData
          ? previewData.failedNodes.map((node) => {
            const recorded = new Set(
              node.nodeFileChanges.map((change) => change.path),
            );
            const extra = node.changedSinceCheckpoint.filter(
              (change) => !recorded.has(change.path),
            ).length;
            const paths = [
              ...node.nodeFileChanges.map((change) => change.path),
              ...node.changedSinceCheckpoint
                .map((change) => change.path)
                .filter((path) => !recorded.has(path)),
            ];
            return (
              <div key={node.nodeRunId} className="mt-2 space-y-1.5">
                <p className="text-xs leading-5">
                  {t("workflowRun.resume.nodeSummary", {
                    nodeId: node.nodeId,
                    nodeFiles: node.nodeFileChanges.length,
                    total: node.changedSinceCheckpoint.length,
                    extra,
                  })}
                </p>
                {paths.length > 0
                  ? (
                    <details>
                      <summary className="cursor-pointer text-xs text-muted-foreground">
                        {t("workflowRun.field.fileChanges")}
                      </summary>
                      <ul className="mt-1 max-h-24 overflow-auto text-xs">
                        {paths.map((path) => <li key={path}>{path}</li>)}
                      </ul>
                    </details>
                  )
                  : null}
              </div>
            );
          })
          : null}

        {previewData
          ? uniqueResumeUnits(previewData.failedNodes).map((name) => (
            <p
              key={name}
              className="mt-2 text-xs leading-5 text-muted-foreground"
            >
              {t("workflowRun.resume.compositeRestart", { name })}
            </p>
          ))
          : null}

        {previewData?.publishedSnapshotId != null &&
            previewData.publishedSnapshotId !== previewData.currentSnapshotId
          ? (
            <label
              className={`mt-3 flex items-start gap-2 text-sm ${
                !previewData.publishedSnapshotSwitchable ? "opacity-50" : ""
              }`}
            >
              <Checkbox
                className="mt-0.5"
                checked={usePublished}
                disabled={!previewData.publishedSnapshotSwitchable ||
                  inspecting ||
                  resume.isPending}
                onCheckedChange={(checked) => {
                  setUsePublished(checked === true);
                  setEditorNodeIds(null);
                  setError(null);
                }}
              />
              <span className="space-y-1">
                <span className="block">
                  {t("workflowRun.resume.switchPublished", {
                    version: previewData.publishedSnapshotVersion,
                    current: previewData.currentSnapshotVersion,
                  })}
                </span>
                {!previewData.publishedSnapshotSwitchable
                  ? (
                    <span className="block text-xs text-muted-foreground">
                      {snapshotReasonText(
                        previewData.publishedSnapshotIncompatibleReason,
                        t,
                      )}
                    </span>
                  )
                  : usePublished
                  ? (
                    <span
                      className="block text-xs text-muted-foreground"
                      role="status"
                    >
                      {t("workflowRun.resume.revisionReset")}
                    </span>
                  )
                  : null}
              </span>
            </label>
          )
          : null}

        <RadioGroup
          className="mt-3 gap-2"
          value={rollback}
          onValueChange={(value) => {
            if (
              value === "keep" ||
              value === "node_files" ||
              value === "checkpoint"
            ) {
              setRollback(value);
            }
          }}
        >
          <label className="flex items-start gap-2 text-sm">
            <RadioGroupItem value="keep" className="mt-0.5" />
            <span>{t("workflowRun.resume.keep")}</span>
          </label>
          <label
            className={`flex items-start gap-2 text-sm ${
              previewData && !previewData.nodeFilesAvailable ? "opacity-50" : ""
            }`}
          >
            <RadioGroupItem
              value="node_files"
              className="mt-0.5"
              disabled={previewData !== undefined &&
                !previewData.nodeFilesAvailable}
            />
            <span className="space-y-1">
              <span className="block">{t("workflowRun.resume.nodeFiles")}</span>
              {nodeFilesReason
                ? (
                  <span className="block text-xs text-muted-foreground">
                    {nodeFilesReason}
                  </span>
                )
                : null}
            </span>
          </label>
          <label
            className={`flex items-start gap-2 text-sm ${
              previewData && !previewData.checkpointAvailable
                ? "opacity-50"
                : ""
            }`}
          >
            <RadioGroupItem
              value="checkpoint"
              className="mt-0.5"
              disabled={previewData !== undefined &&
                !previewData.checkpointAvailable}
            />
            <span className="space-y-1">
              <span className="block">
                {t("workflowRun.resume.checkpoint")}
              </span>
              {checkpointReason
                ? (
                  <span className="block text-xs text-muted-foreground">
                    {checkpointReason}
                  </span>
                )
                : null}
            </span>
          </label>
        </RadioGroup>

        {fileConfirmation && (
          <ul
            className="mt-2 max-h-32 overflow-y-auto space-y-1 text-xs"
            aria-label={t("workflowRun.resume.confirmedPaths")}
          >
            {fileConfirmation.changes.map((change, index) => (
              <li key={`${change.path}:${index}`}>
                {t(
                  change.operation === "restore"
                    ? "workflowRun.recovery.restorePath"
                    : "workflowRun.recovery.deletePath",
                  { path: change.path },
                )}
              </li>
            ))}
          </ul>
        )}
        <p className="mt-2 text-xs text-muted-foreground">
          {t("workflowRun.resume.safetyNote")}
        </p>

        {error
          ? (
            <p
              className="mt-2 whitespace-pre-line text-xs text-destructive"
              role="alert"
            >
              {error}
            </p>
          )
          : null}

        <WorktreeHolderLinks
          holders={busyHolders}
          onOpened={() => onOpenChange(false)}
        />

        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          {(error || preview.isError) && (
            <Button
              type="button"
              variant="outline"
              disabled={preview.isPending || resume.isPending}
              onClick={() => {
                setError(null);
                setBusyHolders([]);
                setRollback("keep");
                previewMutate({ runId });
              }}
            >
              {t("workflowRun.resume.refreshPreview")}
            </Button>
          )}
          {editorNodeIds !== null && (
            <Button
              type="button"
              variant="outline"
              onClick={() =>
                void openEditorForAmbiguity(workflowId, editorNodeIds).then(
                  (opened) => {
                    if (opened) onOpenChange(false);
                  },
                )}
            >
              {t("workflowRun.disambiguation.openEditor")}
            </Button>
          )}
          <Button
            type="button"
            disabled={preview.isPending ||
              preview.isError ||
              previewData === undefined ||
              (rollback !== "keep" && !fileConfirmation) ||
              inspecting ||
              resume.isPending}
            onClick={() => void confirm()}
          >
            {resume.isPending || inspecting
              ? (
                <span className="inline-flex items-center gap-1.5">
                  <Spinner className="size-3.5" />
                  {t("workflowRun.resume.confirm")}
                </span>
              )
              : (
                t("workflowRun.resume.confirm")
              )}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** Unique composite ids that will restart from round 1. */
function uniqueResumeUnits(
  failedNodes: PreviewWorkflowRunResumeResponse["failedNodes"],
): string[] {
  const seen = new Set<string>();
  const names: string[] = [];
  for (const node of failedNodes) {
    const owner = node.resumeUnitNodeId;
    if (owner == null || owner === "" || seen.has(owner)) {
      continue;
    }
    seen.add(owner);
    names.push(owner);
  }
  return names;
}

/** Maps a machine-readable snapshot incompatibility onto the matching translated explanation. */
function snapshotReasonText(
  reason: string | null | undefined,
  t: TFunction,
): string | null {
  if (reason === null || reason === undefined || reason === "") {
    return null;
  }
  const separator = reason.indexOf(":");
  const prefix = separator === -1 ? reason : reason.slice(0, separator);
  const id = separator === -1 ? "" : reason.slice(separator + 1);
  if (prefix === "node_missing") {
    return t(SNAPSHOT_REASON_KEYS.node_missing, { id });
  }
  if (prefix === "node_type_changed") {
    return t(SNAPSHOT_REASON_KEYS.node_type_changed, { id });
  }
  if (prefix === "failure_route_removed") {
    return t(SNAPSHOT_REASON_KEYS.failure_route_removed, { id });
  }
  if (prefix === "start_node_changed") {
    return t(SNAPSHOT_REASON_KEYS.start_node_changed);
  }
  if (prefix === "start_variables_changed") {
    return t(SNAPSHOT_REASON_KEYS.start_variables_changed);
  }
  if (prefix === "variable_type_changed") {
    return t(SNAPSHOT_REASON_KEYS.variable_type_changed, { id });
  }
  if (prefix === "variable_missing") {
    return t(SNAPSHOT_REASON_KEYS.variable_missing, { id });
  }
  if (prefix === "failed_handled_requires_v3") {
    return t(SNAPSHOT_REASON_KEYS.failed_handled_requires_v3);
  }
  if (prefix === "snapshot_resume_changed") {
    return t(SNAPSHOT_REASON_KEYS.snapshot_resume_changed);
  }
  return reason;
}

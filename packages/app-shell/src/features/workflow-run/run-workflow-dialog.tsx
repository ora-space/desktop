import { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import {
  RemoteContractError,
  type InspectWorkflowSkillAmbiguitiesResponse,
  type RewriteWorkflowSkillReferencesResponse,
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
  Input,
  Spinner,
  toast,
} from "@ora/ui";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import { workflowKeys } from "../../state/data/workflows";
import { useCreateWorkflowRun } from "../../state/data/workflow-runs";
import { useUiStore } from "../../state/stores/ui-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { useWorkflowEditorStore } from "../workflow-editor/workflow-editor-store";
import {
  ambiguityBlockingReasons,
  ambiguityNodeIds,
  openEditorForAmbiguity,
} from "./skill-ambiguity-navigation";
import {
  canAutoRepairStaleLocalSkills,
  staleLocalSkillBlockingReasons,
  staleLocalSkillNodeIds,
  staleLocalSkillRepairNames,
  staleLocalSkillRepairPlan,
  staleLocalSkillReplacements,
} from "./stale-local-skill-recovery";
import { WorkflowSkillDisambiguationDialog } from "./workflow-skill-disambiguation-dialog";

interface RunWorkflowDialogProps {
  open: boolean;
  workflow: { id: string; name: string } | null;
  target: { projectId: string; workspaceId: string; taskId?: string } | null;
  onOpenChange: (open: boolean) => void;
}

/** Creates a pending workflow run in the exact Workspace selected from the sidebar row. */
export function RunWorkflowDialog({
  open,
  workflow,
  target,
  onOpenChange,
}: RunWorkflowDialogProps) {
  const { i18n, t } = useTranslation();
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const createRun = useCreateWorkflowRun();
  const selectWorkflowRun = useWorkspaceSelectionStore(
    (state) => state.selectWorkflowRun,
  );
  const [name, setName] = useState("");
  const [allowAgentSwitch, setAllowAgentSwitch] = useState(true);
  const [injectLastFailure, setInjectLastFailure] = useState(true);
  const [attemptedSubmit, setAttemptedSubmit] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const activeAttempt = useRef<AbortController | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [editorRequired, setEditorRequired] = useState(false);
  const [blockedNodeIds, setBlockedNodeIds] = useState<string[]>([]);
  const [ambiguityInspection, setAmbiguityInspection] =
    useState<InspectWorkflowSkillAmbiguitiesResponse | null>(null);
  const resolvedRunName = name.trim() || (workflow?.name.trim() ?? "");
  const nameMissing = resolvedRunName === "";

  // The dialog is global, so seed each newly selected workflow without carrying a prior run name.
  const [seedKey, setSeedKey] = useState<string | null>(null);
  const nextSeedKey =
    open && workflow !== null && target !== null
      ? `${workflow.id}:${workflow.name}:${target.workspaceId}`
      : null;
  useEffect(
    () => () => {
      activeAttempt.current?.abort();
      activeAttempt.current = null;
    },
    [nextSeedKey],
  );
  if (nextSeedKey !== null && nextSeedKey !== seedKey && workflow !== null) {
    setSeedKey(nextSeedKey);
    setName(workflow.name);
    setInjectLastFailure(true);
    setAttemptedSubmit(false);
    setSubmitting(false);
    setError(null);
    setEditorRequired(false);
    setBlockedNodeIds([]);
    setAmbiguityInspection(null);
  }
  if (!open && seedKey !== null) {
    setSeedKey(null);
  }

  /** Persists the run against the already-selected Workspace and focuses it in the shell. */
  async function createRunForSnapshot(
    snapshotId?: string,
    signal?: AbortSignal,
  ): Promise<void> {
    if (workflow === null || target === null || signal?.aborted) return;
    const result = await createRun.mutateAsync({
      projectId: target.projectId,
      workspaceId: target.workspaceId,
      workflowId: workflow.id,
      name: resolvedRunName,
      allowAgentSwitch,
      injectLastFailure,
      ...(snapshotId !== undefined ? { snapshotId } : {}),
    });
    if (signal?.aborted) return;
    useUiStore.getState().expandProject(target.projectId);
    selectWorkflowRun(result.run.id, target.projectId, target.taskId);
    setAmbiguityInspection(null);
    onOpenChange(false);
    resetLocalState();
  }

  async function inspectAmbiguities(
    snapshotId = ambiguityInspection?.snapshotId ?? null,
    signal?: AbortSignal,
  ): Promise<void> {
    await inspectAndRecover(snapshotId, signal);
  }

  /**
   * Rewrites retired local Skill IDs to the current same-named local Catalog IDs, publishes the
   * repaired version atomically, and creates the run against it. Only called on the safe baseline
   * confirmed by `canAutoRepairStaleLocalSkills`.
   */
  async function autoRepairStaleLocalSkills(
    inspection: InspectWorkflowSkillAmbiguitiesResponse,
    signal?: AbortSignal,
  ): Promise<void> {
    if (workflow === null || signal?.aborted) return;
    const plan = staleLocalSkillRepairPlan(inspection);
    if (plan === null) return;
    const separator = i18n.resolvedLanguage === "en-US" ? ", " : "、";
    const editor = useWorkflowEditorStore.getState();
    const saved = (await editor.actions?.saveDraft(workflow.id)) ?? true;
    if (signal?.aborted) return;
    if (!saved) {
      setBlockedNodeIds(staleLocalSkillNodeIds(inspection));
      setEditorRequired(true);
      setError(t("workflowRun.disambiguation.saveEditorFailed"));
      return;
    }
    editor.setDraftRewriting(workflow.id, true);
    let rewriteResult: RewriteWorkflowSkillReferencesResponse;
    try {
      rewriteResult = await client.workflow.rewriteSkillReferences({
        workflowId: workflow.id,
        expectedPublishedSnapshotId: inspection.snapshotId,
        replacements: staleLocalSkillReplacements(plan),
        // Never publish a rewritten version that still cannot start for another Skill reason.
        validation: "full_skill_preflight",
      });
    } catch (cause) {
      if (!signal?.aborted) {
        setBlockedNodeIds(staleLocalSkillNodeIds(inspection));
        setEditorRequired(true);
        setError(
          t("workflowRun.staleLocalSkill.autoRepairFailed", {
            detail: localizeContractError(cause, t),
          }),
        );
      }
      return;
    } finally {
      await queryClient.invalidateQueries({
        queryKey: workflowKeys.draft(workflow.id),
      });
      useWorkflowEditorStore.getState().setDraftRewriting(workflow.id, false);
    }
    if (signal?.aborted) return;
    if (
      rewriteResult.status === "published" &&
      rewriteResult.snapshot !== null
    ) {
      const nextSnapshotId = rewriteResult.snapshot.id;
      void queryClient.invalidateQueries({
        queryKey: workflowKeys.versions(workflow.id),
      });
      void queryClient.invalidateQueries({ queryKey: workflowKeys.library });
      toast.success(
        t("workflowRun.staleLocalSkill.repaired", {
          names: staleLocalSkillRepairNames(plan).join(separator),
        }),
      );
      try {
        await createRunForSnapshot(nextSnapshotId, signal);
      } catch (cause) {
        if (signal?.aborted) return;
        if (
          cause instanceof RemoteContractError &&
          cause.code === "workflow_skill_ambiguous"
        ) {
          await inspectAndRecover(nextSnapshotId, signal);
          return;
        }
        setBlockedNodeIds(staleLocalSkillNodeIds(inspection));
        setEditorRequired(true);
        setError(
          t("workflowRun.disambiguation.publishedStartFailed", {
            detail: localizeContractError(cause, t),
          }),
        );
      }
      return;
    }
    setBlockedNodeIds(staleLocalSkillNodeIds(inspection));
    setEditorRequired(true);
    switch (rewriteResult.status) {
      case "baseline_conflict":
        setError(t("workflowRun.disambiguation.baselineConflict"));
        return;
      case "preflight_failed":
        setError(
          t("workflowRun.disambiguation.preflightFailed", {
            detail:
              rewriteResult.errorMessage ??
              rewriteResult.errorCode ??
              "preflight_failed",
          }),
        );
        return;
      case "no_matches":
        setError(t("workflowRun.disambiguation.noMatches"));
        return;
      case "candidate_unavailable":
        setError(
          t("workflowRun.staleLocalSkill.unavailableCandidate", {
            names: staleLocalSkillRepairNames(plan).join(separator),
          }),
        );
        return;
      default:
        setError(t("workflowRun.staleLocalSkill.editorRequired"));
    }
  }

  /** Inspects the target snapshot, auto-repairs safe stale local IDs, or routes to a dialog/editor. */
  async function inspectAndRecover(
    snapshotId = ambiguityInspection?.snapshotId ?? null,
    signal?: AbortSignal,
    handleAmbiguity = true,
    failingSkillId?: string,
  ): Promise<boolean> {
    if (workflow === null) return true;
    const inspection = await client.workflowRun.inspectSkillAmbiguities({
      workflowId: workflow.id,
      snapshotId,
    });
    if (signal?.aborted) return true;
    const staleLocalSkills = inspection.staleLocalSkills ?? [];
    const failedOnStaleLocalSkill = staleLocalSkills.some(
      (group) => group.oldReference === failingSkillId,
    );
    const hasCoexistingAmbiguity =
      handleAmbiguity &&
      (inspection.groups.length > 0 || inspection.blockingNodes.length > 0);
    if (
      staleLocalSkills.length > 0 &&
      (failedOnStaleLocalSkill || hasCoexistingAmbiguity)
    ) {
      if (
        failedOnStaleLocalSkill &&
        canAutoRepairStaleLocalSkills(inspection)
      ) {
        await autoRepairStaleLocalSkills(inspection, signal);
        return true;
      }
      const separator = i18n.resolvedLanguage === "en-US" ? ", " : "、";
      setBlockedNodeIds(staleLocalSkillNodeIds(inspection));
      setAmbiguityInspection(null);
      setEditorRequired(true);
      setError(
        staleLocalSkillBlockingReasons(inspection, t, separator).join("\n"),
      );
      return true;
    }
    // A missing non-local Skill has nothing this recovery flow can rewrite or offer here.
    if (!handleAmbiguity) return false;
    const reasons = ambiguityBlockingReasons(inspection, t);
    if (reasons.length > 0) {
      setBlockedNodeIds(ambiguityNodeIds(inspection));
      setAmbiguityInspection(null);
      setEditorRequired(true);
      setError(reasons.join("\n"));
    } else if (inspection.groups.length === 0) {
      setAmbiguityInspection(null);
      await createRunForSnapshot(inspection.snapshotId, signal);
    } else {
      setAmbiguityInspection(inspection);
    }
    return true;
  }

  async function openWorkflowInEditor(): Promise<void> {
    if (workflow === null) return;
    const nodeIds = ambiguityInspection
      ? ambiguityNodeIds(ambiguityInspection)
      : blockedNodeIds;
    if (await openEditorForAmbiguity(workflow.id, nodeIds)) {
      onOpenChange(false);
      resetLocalState();
    }
  }

  async function submit(): Promise<void> {
    if (submitting) return;
    if (workflow === null || target === null || nameMissing) {
      setAttemptedSubmit(true);
      return;
    }
    setError(null);
    setEditorRequired(false);
    setBlockedNodeIds([]);
    const controller = new AbortController();
    activeAttempt.current = controller;
    setSubmitting(true);
    let snapshotId: string | undefined;
    try {
      // Pin creation and any follow-up inspection to the same immutable snapshot.
      const detail = await client.workflow.get({ workflowId: workflow.id });
      snapshotId = detail.published?.id;
      await createRunForSnapshot(snapshotId, controller.signal);
    } catch (cause) {
      if (controller.signal.aborted) return;
      if (
        cause instanceof RemoteContractError &&
        (cause.code === "workflow_skill_ambiguous" ||
          cause.code === "workflow_skill_not_found")
      ) {
        const failingSkillId =
          cause.payload.code === "workflow_skill_not_found"
            ? cause.payload.params.skillId
            : undefined;
        try {
          const handled = await inspectAndRecover(
            snapshotId ?? null,
            controller.signal,
            cause.code === "workflow_skill_ambiguous",
            failingSkillId,
          );
          if (!handled) setError(resolveRunWorkflowError(cause, t));
          return;
        } catch (inspectionError) {
          if (!controller.signal.aborted)
            setError(resolveRunWorkflowError(inspectionError, t));
          return;
        }
      }
      setError(resolveRunWorkflowError(cause, t));
    } finally {
      if (activeAttempt.current === controller) {
        activeAttempt.current = null;
        setSubmitting(false);
      }
    }
  }

  /** Clears transient form state whenever the global dialog closes. */
  function resetLocalState(): void {
    activeAttempt.current?.abort();
    activeAttempt.current = null;
    setSubmitting(false);
    setSeedKey(null);
    setName("");
    setAllowAgentSwitch(true);
    setInjectLastFailure(true);
    setAttemptedSubmit(false);
    setError(null);
    setEditorRequired(false);
    setBlockedNodeIds([]);
    setAmbiguityInspection(null);
  }

  return (
    <>
      <AlertDialog
        open={open && ambiguityInspection === null}
        onOpenChange={(next) => {
          if (!next) resetLocalState();
          onOpenChange(next);
        }}
      >
        <AlertDialogContent className="sm:max-w-md">
          <AlertDialogHeader>
            <AlertDialogTitle>{t("sidebar.newWorkflow")}</AlertDialogTitle>
            <AlertDialogDescription>
              {workflow === null
                ? t("workflowRun.runPickWorkflow")
                : t("workflowRun.runInWorkspaceDescription", {
                    name: workflow.name,
                  })}
            </AlertDialogDescription>
          </AlertDialogHeader>

          <div className="mt-2 space-y-1.5">
            <p className="text-xs font-medium text-muted-foreground">
              {t("workflowRun.runName")}
            </p>
            <Input
              value={name}
              onChange={(event) => setName(event.target.value)}
              aria-label={t("workflowRun.runName")}
              aria-invalid={attemptedSubmit && nameMissing}
              placeholder={
                workflow === null
                  ? t("workflowRun.runNamePlaceholder")
                  : t("workflowRun.runNamePlaceholderWithDefault", {
                      name: workflow.name,
                    })
              }
              disabled={workflow === null || target === null}
              onKeyDown={(event) => {
                if (event.key !== "Enter") return;
                event.preventDefault();
                void submit();
              }}
            />
            {attemptedSubmit && nameMissing && (
              <p
                className="text-[11px] leading-5 text-destructive"
                role="status"
              >
                {t("workflowRun.runRequiredName")}
              </p>
            )}
          </div>

          <label className="mt-3 flex items-center gap-2 text-sm">
            <Checkbox
              checked={injectLastFailure}
              onCheckedChange={(checked) =>
                setInjectLastFailure(checked === true)
              }
            />
            {t("workflowRun.injectLastFailure")}
          </label>

          <label className="mt-2 flex items-center gap-2 text-sm">
            <Checkbox
              checked={allowAgentSwitch}
              onCheckedChange={(value) => setAllowAgentSwitch(value === true)}
            />
            {t("workflowRun.allowAgentSwitch")}
          </label>

          {error && (
            <p
              className="mt-2 whitespace-pre-line text-xs text-destructive"
              role="alert"
            >
              {error}
            </p>
          )}
          <AlertDialogFooter>
            <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
            {editorRequired && (
              <Button
                type="button"
                variant="outline"
                onClick={openWorkflowInEditor}
              >
                {t("workflowRun.disambiguation.openEditor")}
              </Button>
            )}
            <Button
              type="button"
              disabled={
                submitting ||
                createRun.isPending ||
                workflow === null ||
                target === null
              }
              onClick={() => void submit()}
            >
              {submitting || createRun.isPending ? (
                <span className="inline-flex items-center gap-1.5">
                  <Spinner className="size-3.5" />
                  {t("common.creating")}
                </span>
              ) : (
                t("workflowRun.createRun")
              )}
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      {workflow !== null && (
        <WorkflowSkillDisambiguationDialog
          open={ambiguityInspection !== null}
          workflowId={workflow.id}
          inspection={ambiguityInspection}
          onOpenChange={(nextOpen) => {
            if (!nextOpen) setAmbiguityInspection(null);
          }}
          onRefresh={() => inspectAmbiguities()}
          onCreateWithSnapshot={createRunForSnapshot}
          onOpenEditor={openWorkflowInEditor}
        />
      )}
    </>
  );
}

/** Maps persisted workflow-run failures onto translated contract messages. */
function resolveRunWorkflowError(cause: unknown, t: TFunction): string {
  return localizeContractError(cause, t);
}

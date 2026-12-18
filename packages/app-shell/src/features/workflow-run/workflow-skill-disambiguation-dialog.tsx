import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import type {
  InspectWorkflowSkillAmbiguitiesResponse,
  SkillReferenceReplacement,
  WorkflowSkillAmbiguityCandidate,
} from "@ora/contracts";
import {
  Badge,
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Spinner,
} from "@ora/ui";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import { workflowKeys } from "../../state/data/workflows";
import { useWorkflowEditorStore } from "../workflow-editor/workflow-editor-store";

export interface WorkflowSkillDisambiguationDialogProps {
  open: boolean;
  workflowId: string;
  inspection: InspectWorkflowSkillAmbiguitiesResponse | null;
  onOpenChange: (open: boolean) => void;
  onRefresh: () => Promise<void>;
  onCreateWithSnapshot: (snapshotId: string) => Promise<void>;
  onOpenEditor: () => void;
}

/**
 * Resolves all bare-name Skill ambiguities in one dialog before creating a workflow run.
 *
 * Only `available` candidates can be selected; `unavailable` and `unknown` candidates are shown
 * read-only. When the draft matches the current published snapshot (ignoring top-level `viewport`),
 * confirming coordinates any open editor, invokes the atomic backend rewrite-and-publish operation,
 * invalidates the draft cache, and creates the run against the new snapshot ID. If publishing
 * succeeds but creating the run fails, retrying reuses the published snapshot ID without
 * publishing a duplicate version.
 */
export function WorkflowSkillDisambiguationDialog({
  open,
  workflowId,
  inspection,
  onOpenChange,
  onRefresh,
  onCreateWithSnapshot,
  onOpenEditor,
}: WorkflowSkillDisambiguationDialogProps) {
  const { t } = useTranslation();
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const [choices, setChoices] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [needsEditor, setNeedsEditor] = useState(false);
  const [needsRefresh, setNeedsRefresh] = useState(false);
  const [publishedSnapshotId, setPublishedSnapshotId] = useState<string | null>(
    null,
  );
  const [inspectionKey, setInspectionKey] = useState<string | null>(null);

  const nextKey =
    open && inspection !== null
      ? `${workflowId}:${inspection.snapshotId}:${inspection.groups.map((g) => g.groupKey).join(",")}`
      : null;
  if (nextKey !== null && nextKey !== inspectionKey) {
    setInspectionKey(nextKey);
    setChoices({});
    setError(null);
    setNeedsEditor(false);
    setNeedsRefresh(false);
    setPublishedSnapshotId(null);
  }
  if (!open && inspectionKey !== null) {
    setInspectionKey(null);
  }

  const groups = inspection?.groups ?? [];
  const canAutoPublish =
    inspection !== null &&
    inspection.isCurrentPublished &&
    inspection.draftMatchesPublished &&
    !needsEditor;
  const allGroupsChosen =
    groups.length > 0 &&
    groups.every((group) => {
      const chosen = choices[group.groupKey];
      return (
        chosen !== undefined &&
        group.candidates.some(
          (candidate) =>
            candidate.availability === "available" &&
            candidate.targetReference === chosen,
        )
      );
    });

  async function handleConfirm(): Promise<void> {
    if (inspection === null || busy) return;
    setBusy(true);
    setError(null);
    setNeedsRefresh(false);

    try {
      // If a prior attempt already published the rewritten version and only creating the run
      // failed, reuse that published snapshot without publishing a second version.
      if (publishedSnapshotId !== null) {
        try {
          await onCreateWithSnapshot(publishedSnapshotId);
          return;
        } catch (cause) {
          setError(
            t("workflowRun.disambiguation.publishedStartFailed", {
              detail: localizeContractError(cause, t),
            }),
          );
          return;
        }
      }

      const replacements: SkillReferenceReplacement[] = [];
      for (const group of groups) {
        const target = choices[group.groupKey];
        if (!target) continue;
        for (const oldReference of group.oldReferences) {
          replacements.push({ oldReference, newReference: target });
        }
      }

      const editor = useWorkflowEditorStore.getState();
      const saved = (await editor.actions?.saveDraft(workflowId)) ?? true;
      if (!saved) {
        setError(t("workflowRun.disambiguation.saveEditorFailed"));
        return;
      }

      editor.setDraftRewriting(workflowId, true);
      let rewriteResult;
      try {
        rewriteResult = await client.workflow.rewriteSkillReferences({
          workflowId,
          expectedPublishedSnapshotId: inspection.snapshotId,
          replacements,
          validation: "full_skill_preflight",
        });
      } finally {
        await queryClient.invalidateQueries({
          queryKey: workflowKeys.draft(workflowId),
        });
        useWorkflowEditorStore.getState().setDraftRewriting(workflowId, false);
      }

      if (rewriteResult.status === "candidate_unavailable") {
        setNeedsRefresh(true);
        setError(t("workflowRun.disambiguation.candidateUnavailable"));
        return;
      }
      if (rewriteResult.status === "baseline_conflict") {
        setNeedsEditor(true);
        setError(t("workflowRun.disambiguation.baselineConflict"));
        return;
      }
      if (rewriteResult.status === "preflight_failed") {
        setNeedsEditor(true);
        setError(
          t("workflowRun.disambiguation.preflightFailed", {
            detail:
              rewriteResult.errorMessage ??
              rewriteResult.errorCode ??
              "preflight_failed",
          }),
        );
        return;
      }
      if (
        rewriteResult.status === "no_matches" ||
        rewriteResult.snapshot === null
      ) {
        setNeedsRefresh(true);
        setError(t("workflowRun.disambiguation.noMatches"));
        return;
      }

      const nextSnapshotId = rewriteResult.snapshot.id;
      setPublishedSnapshotId(nextSnapshotId);
      void queryClient.invalidateQueries({
        queryKey: workflowKeys.versions(workflowId),
      });
      void queryClient.invalidateQueries({ queryKey: workflowKeys.library });
      try {
        await onCreateWithSnapshot(nextSnapshotId);
      } catch (cause) {
        setError(
          t("workflowRun.disambiguation.publishedStartFailed", {
            detail: localizeContractError(cause, t),
          }),
        );
      }
    } catch (cause) {
      setError(localizeContractError(cause, t));
    } finally {
      setBusy(false);
    }
  }

  async function handleRefresh(): Promise<void> {
    if (busy) return;
    setBusy(true);
    setError(null);
    setNeedsRefresh(false);
    try {
      await onRefresh();
    } catch (cause) {
      setError(localizeContractError(cause, t));
    } finally {
      setBusy(false);
    }
  }

  function formatCandidateSource(
    candidate: WorkflowSkillAmbiguityCandidate,
  ): string {
    if (candidate.source.kind === "local") {
      return t("workflowRun.disambiguation.sourceLocal");
    }
    return t("workflowRun.disambiguation.sourcePlugin", {
      plugin: candidate.source.pluginId,
    });
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(nextOpen) => {
        if (!busy) onOpenChange(nextOpen);
      }}
    >
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("workflowRun.disambiguation.title")}</DialogTitle>
          <DialogDescription>
            {canAutoPublish
              ? t("workflowRun.disambiguation.description")
              : inspection &&
                  (!inspection.isCurrentPublished ||
                    !inspection.draftMatchesPublished)
                ? [
                    !inspection.isCurrentPublished &&
                      t("workflowRun.disambiguation.historicalSnapshot"),
                    !inspection.draftMatchesPublished &&
                      t("workflowRun.disambiguation.unpublishedDraft"),
                  ]
                    .filter(Boolean)
                    .join(" ")
                : t("workflowRun.disambiguation.editorOnlyDescription")}
          </DialogDescription>
        </DialogHeader>

        <div className="max-h-80 space-y-4 overflow-y-auto py-1">
          {groups.map((group) => (
            <section
              key={group.groupKey}
              className="space-y-2 rounded-lg border border-border p-3"
            >
              <div>
                <p className="text-sm font-medium">{group.displayName}</p>
                <p className="text-xs text-muted-foreground">
                  {t("workflowRun.disambiguation.affectedNodes", {
                    count: group.affectedNodes.length,
                    nodes: group.affectedNodes
                      .map((node) => node.nodeTitle)
                      .join("、"),
                  })}
                </p>
              </div>
              <div
                className="space-y-1.5"
                role="radiogroup"
                aria-label={group.displayName}
              >
                {group.candidates.map((candidate) => {
                  const selectable =
                    canAutoPublish &&
                    publishedSnapshotId === null &&
                    candidate.availability === "available";
                  const selected =
                    choices[group.groupKey] === candidate.targetReference;
                  return (
                    <label
                      key={candidate.catalogSkillId}
                      className="flex items-center justify-between gap-2 rounded-md border border-border px-2.5 py-2 text-xs data-[disabled=true]:opacity-60"
                      data-disabled={!selectable}
                    >
                      <span className="flex items-center gap-2">
                        <input
                          type="radio"
                          name={`disambiguate-${group.groupKey}`}
                          value={candidate.targetReference}
                          checked={selected}
                          disabled={!selectable || busy}
                          onChange={() =>
                            setChoices((current) => ({
                              ...current,
                              [group.groupKey]: candidate.targetReference,
                            }))
                          }
                        />
                        <span>{formatCandidateSource(candidate)}</span>
                      </span>
                      {candidate.availability === "unavailable" && (
                        <Badge variant="outline">
                          {t("workflowRun.disambiguation.statusUnavailable")}
                        </Badge>
                      )}
                      {candidate.availability === "unknown" && (
                        <Badge variant="outline">
                          {t("workflowRun.disambiguation.statusUnknown")}
                        </Badge>
                      )}
                    </label>
                  );
                })}
              </div>
            </section>
          ))}
        </div>

        {error && (
          <p className="text-xs text-destructive" role="alert">
            {error}
          </p>
        )}

        <DialogFooter>
          <Button
            type="button"
            variant="ghost"
            disabled={busy}
            onClick={() => onOpenChange(false)}
          >
            {t("common.cancel")}
          </Button>
          {needsRefresh && (
            <Button
              type="button"
              variant="outline"
              disabled={busy}
              onClick={() => void handleRefresh()}
            >
              {t("workflowRun.disambiguation.refresh")}
            </Button>
          )}
          <Button
            type="button"
            variant={canAutoPublish ? "outline" : "default"}
            disabled={busy}
            onClick={onOpenEditor}
          >
            {t("workflowRun.disambiguation.openEditor")}
          </Button>
          {canAutoPublish && (
            <Button
              type="button"
              disabled={
                busy || (publishedSnapshotId === null && !allGroupsChosen)
              }
              onClick={() => void handleConfirm()}
            >
              {busy ? (
                <span className="inline-flex items-center gap-1.5">
                  <Spinner className="size-3.5" />
                  {t("workflowRun.disambiguation.confirming")}
                </span>
              ) : publishedSnapshotId !== null ? (
                t("workflowRun.disambiguation.retryWithPublished")
              ) : (
                t("workflowRun.disambiguation.confirm")
              )}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

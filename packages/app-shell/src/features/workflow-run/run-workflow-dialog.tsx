import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import {
  RemoteContractError,
  type InspectWorkflowSkillAmbiguitiesResponse,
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
} from "@ora/ui";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import { useCreateWorkflowRun } from "../../state/data/workflow-runs";
import { useUiStore } from "../../state/stores/ui-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { useWorkflowEditorStore } from "../workflow-editor/workflow-editor-store";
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
  const { t } = useTranslation();
  const client = useContractsClient();
  const createRun = useCreateWorkflowRun();
  const selectWorkflowRun = useWorkspaceSelectionStore(
    (state) => state.selectWorkflowRun,
  );
  const [name, setName] = useState("");
  const [injectLastFailure, setInjectLastFailure] = useState(true);
  const [attemptedSubmit, setAttemptedSubmit] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [editorRequired, setEditorRequired] = useState(false);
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
  if (nextSeedKey !== null && nextSeedKey !== seedKey && workflow !== null) {
    setSeedKey(nextSeedKey);
    setName(workflow.name);
    setInjectLastFailure(true);
    setAttemptedSubmit(false);
    setError(null);
    setEditorRequired(false);
    setAmbiguityInspection(null);
  }
  if (!open && seedKey !== null) {
    setSeedKey(null);
  }

  /** Persists the run against the already-selected Workspace and focuses it in the shell. */
  async function createRunForSnapshot(snapshotId?: string): Promise<void> {
    if (workflow === null || target === null) return;
    const result = await createRun.mutateAsync({
      projectId: target.projectId,
      workspaceId: target.workspaceId,
      workflowId: workflow.id,
      name: resolvedRunName,
      injectLastFailure,
      ...(snapshotId !== undefined ? { snapshotId } : {}),
    });
    useUiStore.getState().expandProject(target.projectId);
    selectWorkflowRun(result.run.id, target.projectId, target.taskId);
    setAmbiguityInspection(null);
    onOpenChange(false);
    resetLocalState();
  }

  async function inspectAmbiguities(): Promise<void> {
    if (workflow === null) return;
    const inspection = await client.workflowRun.inspectSkillAmbiguities({
      workflowId: workflow.id,
      snapshotId: null,
    });
    const unavailableGroups = inspection.groups.filter(
      (group) =>
        !group.candidates.some(
          (candidate) => candidate.availability === "available",
        ),
    );
    if (inspection.blockingNodes.length > 0 || unavailableGroups.length > 0) {
      const nodes = [
        ...inspection.blockingNodes,
        ...unavailableGroups.flatMap((group) => group.affectedNodes),
      ];
      setAmbiguityInspection(null);
      setEditorRequired(true);
      setError(
        t("workflowRun.disambiguation.unresolvable", {
          nodes: [...new Set(nodes.map((node) => node.nodeTitle))].join("、"),
        }),
      );
    } else if (inspection.groups.length === 0) {
      setAmbiguityInspection(null);
      await createRunForSnapshot(inspection.snapshotId);
    } else {
      setAmbiguityInspection(inspection);
    }
  }

  function openWorkflowInEditor(): void {
    if (workflow === null) return;
    const editor = useWorkflowEditorStore.getState();
    const ui = useUiStore.getState();
    const closeDialogs = () => {
      setAmbiguityInspection(null);
      onOpenChange(false);
      resetLocalState();
    };
    if (editor.actions) {
      void editor.actions.select(workflow.id).then(() => {
        if (
          useWorkflowEditorStore.getState().selectedWorkflowId !== workflow.id
        )
          return;
        ui.setWorkflowEditorOpen(true);
        closeDialogs();
      });
    } else {
      editor.setSelectedWorkflowId(workflow.id);
      ui.setWorkflowEditorOpen(true);
      closeDialogs();
    }
  }

  async function submit(): Promise<void> {
    if (workflow === null || target === null || nameMissing) {
      setAttemptedSubmit(true);
      return;
    }
    setError(null);
    setEditorRequired(false);
    try {
      await createRunForSnapshot();
    } catch (cause) {
      if (
        cause instanceof RemoteContractError &&
        cause.code === "workflow_skill_ambiguous"
      ) {
        try {
          await inspectAmbiguities();
          return;
        } catch (inspectionError) {
          setError(resolveRunWorkflowError(inspectionError, t));
          return;
        }
      }
      setError(resolveRunWorkflowError(cause, t));
    }
  }

  /** Clears transient form state whenever the global dialog closes. */
  function resetLocalState(): void {
    setName("");
    setInjectLastFailure(true);
    setAttemptedSubmit(false);
    setError(null);
    setEditorRequired(false);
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

          {error && (
            <p className="mt-2 text-xs text-destructive" role="alert">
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
                createRun.isPending || workflow === null || target === null
              }
              onClick={() => void submit()}
            >
              {createRun.isPending ? (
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
          onRefresh={inspectAmbiguities}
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

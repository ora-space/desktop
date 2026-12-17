import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import {
  usePublishWorkflow,
  useUpdateWorkflowDraft,
  workflowKeys,
} from "../../state/data/workflows";
import { useSkills } from "../../state/hooks/use-skills";
import { useWorkflowEditorStore } from "./workflow-editor-store";
import {
  localSkillReplacementsStillValid,
  replaceLocalSkillsInGraph,
  type LocalSkillReplacement,
} from "./workflow-skill-replacement";

/** How confirming replacements for one already published workflow ended. */
export type ReplaceImportedSkillsResult =
  | { state: "published"; version: string }
  /** Candidates changed since the user chose; nothing was written. */
  | { state: "stale" }
  /** The draft holds unpublished edits a new version would carry along; nothing was written. */
  | { state: "diverged" }
  /** The draft was rewritten, but no version carries it yet. */
  | { state: "publishFailed"; reason: string }
  | { state: "failed"; reason: string };

/** Compares graphs by content, because storage may format the same document differently. */
function isSameGraph(left: string, right: string): boolean {
  return (
    left === right ||
    JSON.stringify(JSON.parse(left)) === JSON.stringify(JSON.parse(right))
  );
}

/**
 * Replaces missing local Skills in a workflow an import already published.
 *
 * Published versions are immutable, so the replacement goes to the draft and is published as a new
 * version. That is only safe while the draft equals the published graph; otherwise publishing would
 * release edits the user has not finished, and the user is sent to the editor instead.
 */
export function useReplaceImportedSkills(workflowId: string) {
  const { t } = useTranslation();
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const skills = useSkills();
  const updateDraft = useUpdateWorkflowDraft();
  const publish = usePublishWorkflow();
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<ReplaceImportedSkillsResult | null>(
    null,
  );

  /** Returns the draft graph, or `null` when publishing it would release unpublished edits. */
  async function publishedDraftGraph(): Promise<string | null> {
    const { draft, published } = await client.workflow.get({ workflowId });
    return published !== null && isSameGraph(draft.graph, published.graph)
      ? draft.graph
      : null;
  }

  /** Rewrites and publishes the draft while the editor keeps it unloaded. */
  async function rewriteAndPublish(
    replacements: readonly LocalSkillReplacement[],
  ): Promise<ReplaceImportedSkillsResult> {
    const { setDraftRewriting } = useWorkflowEditorStore.getState();
    setDraftRewriting(workflowId, true);
    let draftUpdated = false;
    try {
      // Read again: the editor could still save between the first check and the unload.
      const graph = await publishedDraftGraph();
      if (graph === null) return { state: "diverged" };
      await updateDraft.mutateAsync({
        workflowId,
        graph: replaceLocalSkillsInGraph(graph, replacements),
      });
      draftUpdated = true;
      const { snapshot } = await publish.mutateAsync({ workflowId });
      return { state: "published", version: snapshot.version };
    } catch (cause) {
      const reason = localizeContractError(cause, t);
      return { state: draftUpdated ? "publishFailed" : "failed", reason };
    } finally {
      // The editor loads the draft from this cache next, and a read that started before the write
      // must not be what it finds.
      await queryClient.invalidateQueries({
        queryKey: workflowKeys.draft(workflowId),
      });
      setDraftRewriting(workflowId, false);
    }
  }

  /** Checks the choice and the draft first, so the editor is only unloaded for a real write. */
  async function run(
    replacements: readonly LocalSkillReplacement[],
  ): Promise<ReplaceImportedSkillsResult> {
    try {
      const catalog = await skills.refetch();
      if (catalog.error !== null) throw catalog.error;
      if (
        !localSkillReplacementsStillValid(
          replacements,
          catalog.data?.skills ?? [],
          catalog.data?.retiredSkillIds ?? [],
        )
      ) {
        return { state: "stale" };
      }
      // An open editor may hold edits the stored draft does not have yet.
      const saveDraft = async () =>
        (await useWorkflowEditorStore
          .getState()
          .actions?.saveDraft(workflowId)) ?? true;
      const saveFailed = {
        state: "failed",
        reason: t("settings.workflow.saveError"),
      } as const;
      if (!(await saveDraft())) return saveFailed;
      if ((await publishedDraftGraph()) === null) return { state: "diverged" };
      if (!(await saveDraft())) return saveFailed;
    } catch (cause) {
      return { state: "failed", reason: localizeContractError(cause, t) };
    }
    return rewriteAndPublish(replacements);
  }

  /** Replaces the chosen Skills and keeps the outcome for the surface that asked. */
  async function replace(
    replacements: readonly LocalSkillReplacement[],
  ): Promise<void> {
    setBusy(true);
    setResult(null);
    setResult(await run(replacements));
    setBusy(false);
  }

  return { replace, busy, result };
}

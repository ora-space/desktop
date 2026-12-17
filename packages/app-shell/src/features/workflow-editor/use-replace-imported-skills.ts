import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import {
  usePublishWorkflow,
  useUpdateWorkflowDraft,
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
  const skills = useSkills();
  const updateDraft = useUpdateWorkflowDraft();
  const publish = usePublishWorkflow();
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<ReplaceImportedSkillsResult | null>(
    null,
  );

  /** Rechecks the choice and the draft against the backend, then rewrites and publishes. */
  async function write(
    replacements: readonly LocalSkillReplacement[],
  ): Promise<ReplaceImportedSkillsResult> {
    let draftUpdated = false;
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
      const { draft, published } = await client.workflow.get({ workflowId });
      if (published === null || !isSameGraph(draft.graph, published.graph)) {
        return { state: "diverged" };
      }
      await updateDraft.mutateAsync({
        workflowId,
        graph: replaceLocalSkillsInGraph(draft.graph, replacements),
      });
      draftUpdated = true;
      const { snapshot } = await publish.mutateAsync({ workflowId });
      return { state: "published", version: snapshot.version };
    } catch (cause) {
      const reason = localizeContractError(cause, t);
      return { state: draftUpdated ? "publishFailed" : "failed", reason };
    }
  }

  /** Runs the replacement, through the editor when it has this workflow open. */
  async function replace(
    replacements: readonly LocalSkillReplacement[],
  ): Promise<void> {
    setBusy(true);
    setResult(null);
    const editor = useWorkflowEditorStore.getState().actions;
    // An open editor keeps its own copy of the draft. Writing behind it would let its next
    // autosave restore the missing references.
    const outcome =
      editor === null
        ? await write(replacements)
        : await editor.rewriteDraft(workflowId, () => write(replacements));
    setResult(
      outcome ?? {
        state: "failed",
        reason: t("settings.workflow.saveError"),
      },
    );
    setBusy(false);
  }

  return { replace, busy, result };
}

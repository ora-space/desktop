import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import type {
  RewriteWorkflowSkillReferencesResponse,
  SkillReferenceReplacement,
} from "@ora/contracts";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import { workflowKeys } from "../../state/data/workflows";
import {
  resolveLocalSkillNamesForExport,
  useSkills,
} from "../../state/hooks/use-skills";
import { useWorkflowEditorStore } from "./workflow-editor-store";
import { workflowSkillReferenceKey } from "./workflow-skill-reference";
import {
  localSkillReplacementsStillValid,
  type LocalSkillReplacement,
} from "./workflow-skill-replacement";

/** How confirming replacements for one already published workflow ended. */
export type ReplaceImportedSkillsResult =
  | { state: "published"; version: string }
  /** Candidates changed since the user chose; nothing was written. */
  | { state: "stale" }
  /** The draft holds unpublished edits a new version would carry along; nothing was written. */
  | { state: "diverged" }
  | { state: "failed"; reason: string };

/** The part of a stored graph the replacement reads; v3 documents keep it under `graph`. */
interface StoredGraph {
  schemaVersion?: number;
  graph?: StoredGraph;
  nodes?: {
    data?: {
      agentConfig?: { skills?: readonly { skillId?: unknown }[] } | null;
    };
  }[];
}

/**
 * Pairs every spelling of a replaced reference in the published graph with its plugin Skill.
 *
 * The backend rewrites exact strings, while `local:<name>` matches its name ignoring ASCII case,
 * so each spelling the graph carries is sent on its own.
 */
export function skillReferenceReplacements(
  publishedGraph: string,
  replacements: readonly LocalSkillReplacement[],
): SkillReferenceReplacement[] {
  const targets = new Map(
    replacements.map(({ reference, catalogId }) => [
      workflowSkillReferenceKey(reference),
      catalogId,
    ]),
  );
  const document = JSON.parse(publishedGraph) as StoredGraph;
  const graph = document.schemaVersion === 3 ? document.graph : document;
  const pairs = new Map<string, string>();
  for (const node of graph?.nodes ?? []) {
    for (const { skillId } of node.data?.agentConfig?.skills ?? []) {
      if (typeof skillId !== "string" || pairs.has(skillId)) continue;
      const target = targets.get(workflowSkillReferenceKey(skillId));
      if (target !== undefined) pairs.set(skillId, target);
    }
  }
  return [...pairs].map(([oldReference, newReference]) => ({
    oldReference,
    newReference,
  }));
}

/**
 * Replaces missing local Skills in a workflow an import already published.
 *
 * Published versions are immutable, so the replacement goes to the draft and is published as a new
 * version. The backend does both in one transaction, and only while the draft still equals the
 * version the user looked at (a moved canvas aside); otherwise publishing would release edits the
 * user has not finished, and the user is sent to the editor instead.
 */
export function useReplaceImportedSkills(workflowId: string) {
  const { t } = useTranslation();
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const skills = useSkills();
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<ReplaceImportedSkillsResult | null>(
    null,
  );

  /** Rewrites and publishes in one backend call while the editor keeps the draft unloaded. */
  async function rewriteAndPublish(
    replacements: readonly LocalSkillReplacement[],
  ): Promise<ReplaceImportedSkillsResult> {
    const { setDraftRewriting } = useWorkflowEditorStore.getState();
    setDraftRewriting(workflowId, true);
    let response: RewriteWorkflowSkillReferencesResponse;
    try {
      const { published } = await client.workflow.get({ workflowId });
      if (published === null) return { state: "diverged" };
      response = await client.workflow.rewriteSkillReferences({
        workflowId,
        expectedPublishedSnapshotId: published.id,
        replacements: skillReferenceReplacements(published.graph, replacements),
        // Other references may stay missing on purpose; only the chosen Skills must resolve.
        validation: "new_references_only",
      });
    } catch (cause) {
      return { state: "failed", reason: localizeContractError(cause, t) };
    } finally {
      // The editor loads the draft from this cache next, and a read that started before the write
      // must not be what it finds.
      await Promise.all([
        queryClient.invalidateQueries({
          queryKey: workflowKeys.draft(workflowId),
        }),
        queryClient.invalidateQueries({
          queryKey: workflowKeys.versions(workflowId),
        }),
      ]);
      setDraftRewriting(workflowId, false);
    }
    switch (response.status) {
      case "published":
        if (response.snapshot === null) return { state: "stale" };
        // The library lists each workflow's published version; its refetch need not hold the result.
        void queryClient.invalidateQueries({ queryKey: workflowKeys.library });
        return { state: "published", version: response.snapshot.version };
      case "baseline_conflict":
        return { state: "diverged" };
      // The published graph no longer binds the chosen references, or a chosen Skill went away.
      case "no_matches":
      case "candidate_unavailable":
        return { state: "stale" };
      case "preflight_failed":
        return {
          state: "failed",
          reason: response.errorMessage ?? response.errorCode ?? "",
        };
    }
  }

  /** Checks the choice first, and saves the open editor so its edits count as unpublished. */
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
          resolveLocalSkillNamesForExport(catalog.data),
        )
      ) {
        return { state: "stale" };
      }
      const saved =
        (await useWorkflowEditorStore
          .getState()
          .actions?.saveDraft(workflowId)) ?? true;
      if (!saved) {
        return { state: "failed", reason: t("settings.workflow.saveError") };
      }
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

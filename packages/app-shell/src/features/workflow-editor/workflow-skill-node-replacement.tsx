import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { Skill } from "@ora/contracts";
import { Button } from "@ora/ui";
import { useUiStore } from "../../state/stores/ui-store";
import {
  localSkillReferenceName,
  workflowSkillReferenceKey,
} from "./workflow-skill-reference";
import {
  chosenLocalSkillReplacement,
  type LocalSkillChoices,
  type LocalSkillReplacement,
} from "./workflow-skill-replacement";
import { WorkflowSkillReplacementField } from "./workflow-skill-replacement-field";

/** Whole-draft replacement of a missing local Skill, offered from any node that binds it. */
export interface WorkflowSkillReplacementActions {
  /** False while the catalog is unknown, so a Skill still loading is not called missing. */
  isMissing: (reference: string) => boolean;
  candidates: (reference: string) => readonly Skill[];
  /** Same-named current local Skill for a retired local catalog ID, when one exists. */
  localUpdate: (reference: string) => Skill | null;
  /** How many nodes of the draft a confirmation changes. */
  nodeCount: (reference: string) => number;
  onReplace: (replacement: LocalSkillReplacement) => Promise<void>;
}

/**
 * Offers the way out under a missing local Skill in the Agent inspector: replacing it with a plugin
 * Skill of the same name, or importing it when there is none.
 *
 * Every other inspector control edits the selected node only, so the button states how many nodes
 * it changes.
 */
export function WorkflowSkillNodeReplacement({
  reference,
  actions,
}: {
  reference: string;
  actions: WorkflowSkillReplacementActions;
}) {
  const { t } = useTranslation();
  const [choices, setChoices] = useState<LocalSkillChoices>({});
  const [busy, setBusy] = useState(false);
  const openSettingsAt = useUiStore((state) => state.openSettingsAt);
  if (!actions.isMissing(reference)) return null;
  const localCandidate = actions.localUpdate(reference);

  /** Keeps the controls disabled while the catalog is reread, so one choice applies once. */
  async function apply(replacement: LocalSkillReplacement): Promise<void> {
    setBusy(true);
    await actions.onReplace(replacement);
    setBusy(false);
  }

  if (localCandidate?.availability === "available") {
    return (
      <Button
        type="button"
        size="sm"
        variant="outline"
        className="col-span-full justify-self-start"
        disabled={busy}
        onClick={() => void apply({ reference, catalogId: localCandidate.id })}
      >
        {t("settings.workflow.replacement.updateLocalNodes", {
          total: actions.nodeCount(reference),
        })}
      </Button>
    );
  }

  const candidates = actions.candidates(reference);
  const unavailableLocalHint =
    localCandidate !== null ? (
      <p className="text-xs text-muted-foreground">
        {t("settings.workflow.replacement.localUnavailable")}
      </p>
    ) : null;
  if (candidates.length === 0) {
    return (
      <div className="col-span-full space-y-2">
        {unavailableLocalHint}
        <Button
          type="button"
          size="sm"
          variant="outline"
          className="justify-self-start"
          onClick={() => openSettingsAt("skills")}
        >
          {t("settings.workflow.transfer.goImportSkill")}
        </Button>
      </div>
    );
  }
  const catalogId = chosenLocalSkillReplacement(reference, candidates, choices);

  return (
    <div className="col-span-full space-y-2">
      {unavailableLocalHint}
      <WorkflowSkillReplacementField
        name={
          localSkillReferenceName(reference) ??
          localCandidate?.name ??
          candidates[0]?.name ??
          reference
        }
        candidates={candidates}
        value={catalogId}
        disabled={busy}
        onChange={(next) =>
          setChoices({ [workflowSkillReferenceKey(reference)]: next })
        }
      />
      <Button
        type="button"
        size="sm"
        variant="outline"
        disabled={busy || catalogId === null}
        onClick={() => {
          if (catalogId !== null) void apply({ reference, catalogId });
        }}
      >
        {t("settings.workflow.replacement.applyNodes", {
          total: actions.nodeCount(reference),
        })}
      </Button>
    </div>
  );
}

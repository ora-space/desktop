import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@ora/ui";
import {
  plannedLocalSkillReplacements,
  type LocalSkillChoices,
} from "./workflow-skill-replacement";
import type {
  WorkflowDependency,
  WorkflowDependencyFix,
} from "./workflow-transfer";
import { useDifferingLocalSkills } from "./use-local-skill-digests";
import type { LocalSkillDigests } from "./workflow-skill-digest";
import { WorkflowTransferDependencies } from "./workflow-transfer-dependencies";
import {
  useReplaceImportedSkills,
  type ReplaceImportedSkillsResult,
} from "./use-replace-imported-skills";

/**
 * Dependencies of one workflow the import created, with the replacement of missing local Skills.
 *
 * The workflow is already published, so confirming publishes one new version for every Skill
 * chosen here rather than one per Skill.
 */
export function ImportedWorkflowDependencies({
  workflowId,
  name,
  dependencies,
  skillDigests,
  onOpenEditor,
  onResolve,
}: {
  workflowId: string;
  name: string;
  dependencies: readonly WorkflowDependency[];
  skillDigests: LocalSkillDigests;
  onOpenEditor: () => void;
  onResolve?: (
    dependency: WorkflowDependency,
    fix: WorkflowDependencyFix,
  ) => void;
}) {
  const { t } = useTranslation();
  const [choices, setChoices] = useState<LocalSkillChoices>({});
  const { replace, busy, result } = useReplaceImportedSkills(workflowId);
  const differingSkills = useDifferingLocalSkills(dependencies, skillDigests);
  const replacements = plannedLocalSkillReplacements(dependencies, choices);

  return (
    <div className="space-y-2">
      <WorkflowTransferDependencies
        title={name}
        dependencies={dependencies}
        variant="import"
        onChooseSkillSource={onOpenEditor}
        onResolve={onResolve}
        differingSkills={differingSkills}
        replacement={{ choices, disabled: busy, onChange: setChoices }}
      />
      {(replacements.length > 0 || result !== null) && (
        <div className="flex items-center justify-end gap-3">
          {result !== null && (
            <ReplacementResult result={result} onOpenEditor={onOpenEditor} />
          )}
          {replacements.length > 0 && (
            <Button
              size="sm"
              variant="outline"
              disabled={busy}
              onClick={() => void replace(replacements)}
            >
              {t("settings.workflow.replacement.publish")}
            </Button>
          )}
        </div>
      )}
    </div>
  );
}

/** States what happened to the draft and the published version, and where to finish the rest. */
function ReplacementResult({
  result,
  onOpenEditor,
}: {
  result: ReplaceImportedSkillsResult;
  onOpenEditor: () => void;
}) {
  const { t } = useTranslation();
  const published = result.state === "published";
  return (
    <p
      role={published ? "status" : "alert"}
      className={
        published
          ? "min-w-0 flex-1 text-[12px] text-muted-foreground"
          : "min-w-0 flex-1 text-[12px] text-destructive"
      }
    >
      {t(`settings.workflow.replacement.${result.state}`, {
        version: published ? result.version : "",
        reason: "reason" in result ? result.reason : "",
      })}
      {(result.state === "diverged" || result.state === "publishFailed") && (
        <button
          type="button"
          className="ml-2 text-blue-600 hover:underline dark:text-blue-400"
          onClick={onOpenEditor}
        >
          {t("settings.workflow.replacement.openEditor")}
        </button>
      )}
    </p>
  );
}

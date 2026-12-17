import { useId } from "react";
import { useTranslation } from "react-i18next";
import type { Skill } from "@ora/contracts";
import { usePluginSourceName } from "../../state/hooks/use-installed-plugins";
import { workflowSkillLabel } from "./workflow-skill-reference";

/**
 * Lets the user pick a plugin Skill for a missing local one, naming each candidate's source.
 *
 * The import preview, the import report, and the Agent inspector share it, so the same question
 * reads the same wherever a missing local Skill is met.
 */
export function WorkflowSkillReplacementField({
  name,
  candidates,
  value,
  disabled = false,
  onChange,
}: {
  /** Name of the missing local Skill. */
  name: string;
  candidates: readonly Skill[];
  /** Catalog ID of the chosen candidate, or `null` while the Skill stays missing. */
  value: string | null;
  disabled?: boolean;
  onChange: (catalogId: string | null) => void;
}) {
  const { t } = useTranslation();
  const pluginSourceName = usePluginSourceName();
  const hintId = useId();
  return (
    <div className="space-y-1">
      <select
        aria-label={t("settings.workflow.replacement.choose", { name })}
        aria-describedby={hintId}
        value={value ?? ""}
        disabled={disabled}
        onChange={(event) =>
          onChange(event.target.value === "" ? null : event.target.value)
        }
        className="h-8 w-full min-w-0 rounded-md border border-input bg-background px-2 text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
      >
        <option value="">{t("settings.workflow.replacement.keep")}</option>
        {candidates.map((skill) => (
          <option key={skill.id} value={skill.id}>
            {workflowSkillLabel(skill, pluginSourceName, t).label}
          </option>
        ))}
      </select>
      <p id={hintId} className="text-[11px] text-muted-foreground">
        {value === null
          ? t("settings.workflow.replacement.keepHint")
          : t("settings.workflow.replacement.useHint")}
      </p>
    </div>
  );
}

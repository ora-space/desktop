import type { WorkflowChoice } from "@ora/workflow-mock";
import { OverflowText } from "../../components/overflow-text";
import { SourceParts } from "../../components/source-parts";
import { WorkflowSkillStatusBadge } from "./workflow-skill-status-badge";

/**
 * A Skill in the inspector's narrow lists: its name, then where it comes from.
 *
 * A reference that resolves to no Skill has no source to show, so it keeps its single line.
 * A problem state is a badge of its own, which the name and the source give way to.
 */
export function WorkflowSkillName({
  skill,
}: {
  skill: Pick<WorkflowChoice, "label" | "parts">;
}) {
  if (skill.parts === undefined) {
    return <OverflowText text={skill.label} className="text-xs" />;
  }
  const { name, source, status } = skill.parts;
  return (
    <span className="block min-w-0 flex-1">
      <OverflowText text={name} className="text-xs" />
      <span className="flex min-w-0 items-center gap-1 text-[11px] text-muted-foreground">
        <OverflowText text={source.join(" · ")} className="min-w-0 flex-1">
          <SourceParts parts={source} />
        </OverflowText>
        {status !== undefined && <WorkflowSkillStatusBadge status={status} />}
      </span>
    </span>
  );
}

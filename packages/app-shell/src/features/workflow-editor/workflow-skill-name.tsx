import type { WorkflowChoice } from "@ora/workflow-mock";
import { OverflowText } from "../../components/overflow-text";
import { SourceParts } from "../../components/source-parts";

/**
 * A Skill in the inspector's narrow lists: its name, then where it comes from.
 *
 * A reference that resolves to no Skill has no source to show, so it keeps its single line.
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
      <OverflowText
        text={[...source, ...(status === undefined ? [] : [status])].join(
          " · ",
        )}
        className="text-[11px] text-muted-foreground"
      >
        <span className="flex min-w-0">
          <SourceParts parts={source} />
          {status !== undefined && (
            <span className="shrink-0 whitespace-pre"> · {status}</span>
          )}
        </span>
      </OverflowText>
    </span>
  );
}

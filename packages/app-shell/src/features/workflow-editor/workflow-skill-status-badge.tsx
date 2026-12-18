import { Badge } from "@ora/ui";

/**
 * A Skill's problem state as its own badge, so a truncated name or source cannot hide it.
 *
 * The badge keeps its full width on one line; the name and source beside it give way instead.
 */
export function WorkflowSkillStatusBadge({ status }: { status: string }) {
  return (
    <Badge variant="outline" className="h-4 px-1 text-[10px]">
      {status}
    </Badge>
  );
}

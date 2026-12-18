import type { ReactNode } from "react";
import { IconChevronDown, IconChevronRight } from "@tabler/icons-react";
import { useUiStore, type SidebarGroup } from "../../state/stores/ui-store";

/** Search temporarily reveals matches without changing the user's fold choices. */
export function SidebarSection({
  projectId,
  group,
  forceExpanded,
  label,
  action,
  children,
}: {
  projectId: string;
  group: SidebarGroup;
  forceExpanded: boolean;
  label: string;
  action?: ReactNode;
  children: ReactNode;
}) {
  const collapsed = useUiStore((s) =>
    s.collapsedGroups.get(projectId)?.has(group),
  );
  const expanded = forceExpanded || !collapsed;
  const Chevron = expanded ? IconChevronDown : IconChevronRight;
  return (
    <section>
      <div className="flex h-7 items-center gap-1 pl-[26px] pr-1 text-[11px] font-medium text-muted-foreground">
        <h3 className="min-w-0 flex-1 text-[11px] font-medium">
          <button
            type="button"
            className="flex h-7 w-full items-center gap-1 rounded-md hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring"
            aria-expanded={expanded}
            aria-disabled={forceExpanded}
            onClick={() => {
              if (!forceExpanded)
                useUiStore.getState().toggleGroup(projectId, group);
            }}
          >
            <Chevron className="size-3.5" aria-hidden />
            <span className="truncate">{label}</span>
          </button>
        </h3>
        {action}
      </div>
      {expanded && children}
    </section>
  );
}
/** Empty-group copy aligned with the rows that would sit under the header. */
export function SidebarSectionEmpty({
  children,
  depth = 1,
}: {
  children: ReactNode;
  depth?: 1 | 2;
}) {
  return (
    <p
      className="py-0.5 pr-2 text-[11px] text-muted-foreground/80"
      style={{ paddingLeft: `${8 + (depth + 1) * 18}px` }}
    >
      {children}
    </p>
  );
}

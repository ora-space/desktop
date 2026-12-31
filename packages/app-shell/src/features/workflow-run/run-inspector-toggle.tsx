import { useTranslation } from "react-i18next";
import {
  IconLayoutSidebarRightCollapse,
  IconLayoutSidebarRightExpand,
} from "@tabler/icons-react";
import { Button, cn } from "@ora/ui";

export function RunInspectorToggle({
  open,
  onToggle,
}: {
  open: boolean;
  onToggle: () => void;
}) {
  const { t } = useTranslation();
  const label = t(
    open
      ? "workflowRun.inspector.collapse"
      : "workflowRun.theater.openInspector",
  );
  return (
    <Button
      type="button"
      variant="ghost"
      size="icon-sm"
      className={cn(
        "size-8 shrink-0 cursor-pointer rounded-[var(--wf-radius-control)] border shadow-xs transition-[background-color,border-color,color] duration-150",
        open
          ? "border-[color:var(--wf-accent)]/40 bg-[var(--wf-accent-soft)] text-[var(--wf-accent)] hover:bg-[var(--wf-accent-soft)]"
          : "border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] text-muted-foreground hover:border-[color:var(--wf-border-hover)] hover:bg-[var(--wf-surface-inset)] hover:text-foreground",
      )}
      aria-label={label}
      title={label}
      aria-pressed={open}
      onPointerDown={(event) => event.stopPropagation()}
      onClick={onToggle}
    >
      {open ? (
        <IconLayoutSidebarRightCollapse className="size-4" />
      ) : (
        <IconLayoutSidebarRightExpand className="size-4" />
      )}
    </Button>
  );
}

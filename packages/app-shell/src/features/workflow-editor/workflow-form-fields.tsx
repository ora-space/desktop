import { useState, type ComponentProps, type ReactNode } from "react";
import { IconChevronRight } from "@tabler/icons-react";
import { Button, Label, Switch, cn } from "@ora/ui";

/** Unified checked accent for every workflow inspector Switch (light + dark). */
export const WORKFLOW_SWITCH_CLASS =
  "shrink-0 data-checked:bg-[var(--wf-accent)] hover:data-checked:opacity-90";

/** Standard helper/hint copy under workflow inspector fields (11.5px / 1.45). */
export const WORKFLOW_FIELD_HELPER_CLASS =
  "text-[11.5px] leading-[1.45] text-muted-foreground";

/** Standard inline validation error copy in workflow forms. */
export const WORKFLOW_FIELD_ERROR_CLASS =
  "text-[11.5px] leading-[1.45] text-destructive";

/** Standard label + control field wrapper on a strict 4px/6px vertical rhythm. */
export function InspectorField({
  label,
  htmlFor,
  hint,
  action,
  className,
  children,
}: {
  label: string;
  htmlFor: string;
  hint?: ReactNode;
  action?: ReactNode;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div className={cn("min-w-0 space-y-1.5", className)}>
      <div className="flex min-w-0 items-center justify-between gap-2">
        <Label
          htmlFor={htmlFor}
          className="min-w-0 text-[12.5px] font-medium text-foreground/90"
        >
          {label}
        </Label>
        {action}
      </div>
      {children}
      {hint !== undefined && hint !== null && (
        <p className={cn("mt-1", WORKFLOW_FIELD_HELPER_CLASS)}>{hint}</p>
      )}
    </div>
  );
}

/** Visual section group with subtle top hairline divider and normal-case heading. */
export function WorkflowNodeSection({
  title,
  action,
  ariaLabel,
  className,
  children,
}: {
  title: string;
  action?: ReactNode;
  ariaLabel?: string;
  className?: string;
  children: ReactNode;
}) {
  return (
    <section
      aria-label={ariaLabel}
      className={cn(
        "min-w-0 space-y-3.5 [&+&]:border-t [&+&]:border-border/60 [&+&]:pt-5",
        className,
      )}
    >
      <div className="flex min-w-0 items-center justify-between gap-2">
        <h4 className="min-w-0 truncate text-[12px] font-semibold text-foreground">
          {title}
        </h4>
        {action}
      </div>
      <div className="min-w-0 space-y-3.5">{children}</div>
    </section>
  );
}

/** Collapsible inspector section with a subtle disclosure trigger and collapsed summary pill. */
export function WorkflowCollapsibleSection({
  title,
  summary,
  defaultOpen = true,
  className,
  children,
}: {
  title: string;
  summary?: string;
  defaultOpen?: boolean;
  className?: string;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <section
      aria-label={title}
      className={cn(
        "min-w-0 [&+&]:border-t [&+&]:border-border/60 [&+&]:pt-4",
        className,
      )}
    >
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
        className="flex h-9 w-full min-w-0 items-center justify-between gap-2 rounded-[var(--wf-radius-control)] px-1.5 -mx-1.5 text-left transition-colors outline-none hover:bg-muted/55 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-ring/45"
      >
        <span className="flex min-w-0 items-center gap-1.5">
          <IconChevronRight
            aria-hidden="true"
            className={cn(
              "size-3.5 shrink-0 text-muted-foreground transition-transform duration-150",
              open && "rotate-90",
            )}
          />
          <span className="truncate text-[12px] font-semibold text-foreground">
            {title}
          </span>
        </span>
        {!open && summary !== undefined && summary !== "" && (
          <span className="max-w-[55%] shrink-0 truncate rounded-[var(--wf-radius-chip)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-2 py-0.5 text-[11px] font-medium text-muted-foreground">
            {summary}
          </span>
        )}
      </button>
      {open && <div className="mt-3 min-w-0 space-y-3.5">{children}</div>}
    </section>
  );
}

/** Unified full-width dashed "Add item" button across inspector list editors. */
export function WorkflowAddItemButton({
  className,
  children,
  ...props
}: ComponentProps<typeof Button>) {
  return (
    <Button
      type="button"
      variant="outline"
      size="sm"
      className={cn(
        "h-8 w-full justify-center gap-1.5 rounded-[var(--wf-radius-control)] border-dashed border-[var(--wf-border-control)] bg-transparent text-[12.5px] font-medium text-muted-foreground hover:border-[var(--wf-border-hover)] hover:bg-[var(--wf-surface-inset)] hover:text-foreground",
        className,
      )}
      {...props}
    >
      {children}
    </Button>
  );
}

/** Failure-branch routing toggle placed inside the reliability section of Agent & Script nodes. */
export function WorkflowFailureRouteSwitch({
  id,
  label,
  checked,
  onCheckedChange,
}: {
  id: string;
  label: string;
  checked: boolean;
  onCheckedChange: (enabled: boolean) => void;
}) {
  return (
    <div className="flex min-w-0 items-center justify-between gap-3 rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-3 py-2.5">
      <Label
        htmlFor={id}
        className="min-w-0 flex-1 cursor-pointer text-[12.5px] font-medium text-foreground/90"
      >
        {label}
      </Label>
      <Switch
        id={id}
        size="sm"
        className={WORKFLOW_SWITCH_CLASS}
        aria-label={label}
        checked={checked}
        onCheckedChange={(next) => onCheckedChange(next)}
      />
    </div>
  );
}

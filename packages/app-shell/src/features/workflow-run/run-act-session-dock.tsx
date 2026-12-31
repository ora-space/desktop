import { Button, cn } from "@ora/ui";
import {
  IconArrowBackUp,
  IconMessageCircle,
  IconSparkles,
} from "@tabler/icons-react";
import { useTranslation } from "react-i18next";

export type ActSessionDockTone = "stage" | "hitl";

interface RunActSessionDockProps {
  open: boolean;
  messageCount: number;
  onOpenChange: (open: boolean) => void;
  /** Amber chrome when the dock lives inside HITL action cluster. */
  tone?: ActSessionDockTone;
  /** Compact icon-only form for cramped footers or inline chat composer slots. */
  compact?: boolean;
}

/**
 * Session-mode entry shared by card headers, embedded HITL (accessory), and
 * inline chat return controls. Stage mode renders a scannable pill with label;
 * HITL / compact slots keep the tight icon footprint.
 */
export function RunActSessionDock({
  open,
  messageCount,
  onOpenChange,
  tone = "stage",
  compact = false,
}: RunActSessionDockProps) {
  const { t } = useTranslation();
  const hitlTone = tone === "hitl";
  const iconOnly = hitlTone || compact;
  const showDockSpark = messageCount === 0;
  const label = open
    ? t("workflowRun.conversation.backToAct")
    : t("workflowRun.conversation.open");

  return (
    <Button
      type="button"
      variant="ghost"
      size={iconOnly ? "icon-sm" : "sm"}
      data-hitl-accessory=""
      className={cn(
        "group/session-dock relative shrink-0 cursor-pointer",
        "transition-[transform,background-color,border-color,box-shadow,color] duration-150 motion-reduce:transition-none",
        hitlTone
          ? cn(
              "size-8 rounded-full border border-amber-500/25 bg-background/70 text-amber-950/80",
              "hover:border-amber-500/40 hover:bg-amber-500/10 hover:text-amber-950",
              "dark:text-amber-100/85 dark:hover:text-amber-50",
              open &&
                "border-amber-500/45 bg-amber-500/15 text-amber-950 dark:text-amber-50",
            )
          : iconOnly
            ? cn(
                "size-8 rounded-[var(--wf-radius-control)] border shadow-xs",
                open
                  ? "border-[color:var(--wf-accent)]/40 bg-[var(--wf-accent-soft)] text-[var(--wf-accent)] hover:bg-[var(--wf-accent-soft)]"
                  : "border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] text-muted-foreground hover:border-[color:var(--wf-border-hover)] hover:text-foreground",
              )
            : cn(
                "h-8 gap-1.5 rounded-[var(--wf-radius-control)] border px-2.5 text-xs font-medium shadow-xs",
                open
                  ? "border-[color:var(--wf-accent)]/40 bg-[var(--wf-accent-soft)] text-[var(--wf-accent)] hover:bg-[var(--wf-accent-soft)]"
                  : "border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] text-foreground/85 hover:border-[color:var(--wf-border-hover)] hover:bg-[var(--wf-surface-inset)] hover:text-foreground",
              ),
      )}
      aria-expanded={open}
      aria-label={label}
      title={label}
      onClick={(event) => {
        event.stopPropagation();
        onOpenChange(!open);
      }}
      onKeyDown={(event) => event.stopPropagation()}
      onPointerDown={(event) => event.stopPropagation()}
    >
      {open ? (
        <>
          <IconArrowBackUp className="size-3.5 shrink-0" aria-hidden="true" />
          {!iconOnly && <span className="truncate">{label}</span>}
        </>
      ) : iconOnly ? (
        <span className="relative flex size-5 items-center justify-center">
          <IconMessageCircle className={hitlTone ? "size-4" : "size-[17px]"} />
          {showDockSpark && (
            <span
              className={cn(
                "absolute rounded-full border bg-background p-0.5 shadow-xs",
                hitlTone
                  ? "-right-1.5 -top-1.5 border-amber-500/25"
                  : "-right-2 -top-2 border-border/60",
              )}
            >
              <IconSparkles
                className={cn(
                  "size-2.5 transition-transform duration-150 group-hover/session-dock:rotate-12 motion-reduce:transition-none",
                  hitlTone
                    ? "text-amber-700 dark:text-amber-300"
                    : "text-[var(--wf-accent)]",
                )}
              />
            </span>
          )}
          {messageCount > 0 && (
            <span
              className={cn(
                "absolute flex min-w-4 items-center justify-center rounded-full px-1 text-[9.5px] font-semibold leading-4 tabular-nums",
                hitlTone
                  ? "-right-1 -top-1 border border-amber-600/20 bg-amber-700 text-amber-50 dark:bg-amber-500 dark:text-amber-950"
                  : "-right-1.5 -top-1 border border-background bg-primary text-primary-foreground",
              )}
            >
              {messageCount}
            </span>
          )}
        </span>
      ) : (
        <>
          <IconMessageCircle
            className="size-3.5 shrink-0 text-[var(--wf-accent)]"
            aria-hidden="true"
          />
          <span className="truncate">{label}</span>
          {messageCount > 0 && (
            <span className="inline-flex min-w-4 items-center justify-center rounded-full bg-[var(--wf-accent-soft)] px-1.5 text-[10px] font-semibold leading-4 tabular-nums text-[var(--wf-accent)]">
              {messageCount}
            </span>
          )}
        </>
      )}
    </Button>
  );
}

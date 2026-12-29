import { IconAlertTriangle } from "@tabler/icons-react";
import type { ReactNode } from "react";
import { Button, Spinner, cn } from "@ora/ui";

/** How the parked step is doing, expressed only as the dot beside the summary. */
export type StepBarTone = "ready" | "waiting" | "paused" | "danger";

/** One decision the bar offers; the caller owns what it actually does. */
export interface StepBarAction {
  testId: string;
  label: string;
  onClick: () => void;
  disabled?: boolean;
  /** The action's request is in flight; its icon becomes a spinner. */
  busy?: boolean;
  icon?: ReactNode;
}

/** A supporting line under the summary: a blocker reason, a warning, or a stop cause. */
export interface StepBarNote {
  text: string;
  tone?: "warning" | "danger";
  /** Stable handle for a note a surface-specific test or telemetry keys off. */
  testId?: string;
}

/** A titled run of notes, e.g. the reasons a previous completion was refused. */
export interface StepBarNoteGroup {
  title?: string;
  notes: StepBarNote[];
}

export interface RunNodeStepBarProps {
  tone: StepBarTone;
  /** One sentence describing the state of the parked step. */
  summary: string;
  /** Reasons and warnings, rendered only when there is something to explain. */
  noteGroups?: StepBarNoteGroup[];
  /**
   * Structured block rendered between the action row and the notes, e.g. the checklist. It
   * scrolls inside a bounded height so a long block cannot push the composer out of view.
   */
  details?: ReactNode;
  /** Quiet actions, ordered left to right before the primary one. */
  secondary?: StepBarAction[];
  /** The recommended action, rendered solid at the trailing edge. */
  primary?: StepBarAction;
}

const TONE_STRIP: Record<StepBarTone, string> = {
  ready: "border-emerald-500/15 bg-emerald-500/[0.06]",
  waiting: "border-amber-500/20 bg-amber-500/[0.06]",
  paused: "border-border/70 bg-muted/50",
  danger: "border-destructive/20 bg-destructive/[0.04]",
};

const TONE_DOT: Record<StepBarTone, string> = {
  ready: "bg-emerald-500 ring-emerald-500/15",
  waiting: "bg-amber-500 ring-amber-500/15",
  paused: "bg-muted-foreground/50 ring-muted-foreground/10",
  danger: "bg-destructive ring-destructive/15",
};

/**
 * The workflow step's pending decision, docked inside the top of the composer shell.
 *
 * Mirrors the approval bars chat and IDE agents use: one line for the state, at most two quiet
 * actions next to a single solid one, and the reasons listed only when something actually blocks
 * completion. It lives in the composer card, so it never floats over the transcript.
 */
export function RunNodeStepBar({
  tone,
  summary,
  noteGroups = [],
  details,
  secondary = [],
  primary,
}: RunNodeStepBarProps) {
  return (
    <div
      data-testid="node-step-bar"
      data-tone={tone}
      role="group"
      aria-label={summary}
      className={cn(
        "flex flex-col gap-1 rounded-t-[11px] border-b px-2.5 py-1.5",
        TONE_STRIP[tone],
      )}
    >
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
        {/* The label carries its own basis so a crowded narrow bar wraps the action group onto
            the next line instead of squeezing the state text down to nothing. */}
        <div className="flex min-w-0 flex-1 basis-48 items-center gap-2">
          <span
            aria-hidden="true"
            className={cn(
              "size-1.5 shrink-0 rounded-full ring-4",
              TONE_DOT[tone],
              tone === "waiting" && "animate-pulse motion-reduce:animate-none",
            )}
          />
          <p
            className="min-w-0 flex-1 truncate pl-0.5 text-[13px] font-medium text-foreground/85"
            title={summary}
          >
            {summary}
          </p>
        </div>
        {(secondary.length > 0 || primary !== undefined) && (
          <div className="ms-auto flex min-w-0 flex-wrap items-center justify-end gap-1">
            {secondary.map((action) => (
              <Button
                key={action.testId}
                type="button"
                size="sm"
                variant="ghost"
                data-testid={action.testId}
                disabled={action.disabled}
                className="h-7 px-2 text-xs font-normal text-muted-foreground hover:text-foreground"
                onClick={action.onClick}
              >
                {action.label}
              </Button>
            ))}
            {primary !== undefined && (
              <Button
                type="button"
                size="sm"
                data-testid={primary.testId}
                disabled={primary.disabled}
                aria-busy={primary.busy}
                className="h-7 max-w-full gap-1 px-2.5 text-xs"
                title={primary.label}
                onClick={primary.onClick}
              >
                {primary.busy ? (
                  <Spinner className="size-3.5" aria-hidden="true" />
                ) : (
                  primary.icon
                )}
                <span className="min-w-0 truncate">{primary.label}</span>
              </Button>
            )}
          </div>
        )}
      </div>
      {details !== undefined && (
        // A legal checklist has up to 32 items with descriptions and diffs; without a height cap
        // it grew the composer card until the input and the actions fell outside the window.
        <div
          data-testid="node-step-bar-details"
          className="max-h-[min(30vh,16rem)] min-w-0 overflow-y-auto overscroll-contain"
        >
          {details}
        </div>
      )}
      {noteGroups.length > 0 && (
        // Long reason lists stay inside a bounded, scrollable region: the transcript and the
        // composer's input and actions must remain reachable even when a verdict lists dozens
        // of unmet criteria. The summary and actions above never scroll out of sight.
        <div
          data-testid="node-step-bar-notes"
          className="max-h-24 min-w-0 space-y-0.5 overflow-y-auto overscroll-contain pl-3.5 pr-1"
        >
          {noteGroups.map((group, groupIndex) => (
            <div key={group.title ?? `group-${groupIndex}`}>
              {group.title !== undefined && (
                <p className="text-[11px] font-medium leading-4 text-muted-foreground/80">
                  {group.title}
                </p>
              )}
              <ul className="space-y-0.5">
                {group.notes.map((note, index) => (
                  <li
                    key={`${note.text}:${index}`}
                    data-testid={note.testId}
                    className={cn(
                      "flex items-start gap-1 text-[11px] leading-4",
                      note.tone === "danger"
                        ? "text-destructive"
                        : "text-amber-700 dark:text-amber-300",
                    )}
                  >
                    <IconAlertTriangle
                      className="mt-0.5 size-3 shrink-0"
                      aria-hidden="true"
                    />
                    <span className="min-w-0">{note.text}</span>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

import { useEffect, useMemo, useRef, useState, type SVGProps } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@ora/ui";
import type {
  WorkflowHistoryEvent,
  WorkflowHistoryStep,
} from "../workflow-history";

interface WorkflowHistoryControlsProps {
  canUndo: boolean;
  canRedo: boolean;
  past: WorkflowHistoryStep[];
  future: WorkflowHistoryStep[];
  currentEvent: WorkflowHistoryEvent | null;
  currentMeta?: WorkflowHistoryStep["meta"];
  readOnly: boolean;
  onUndo: () => void;
  onRedo: () => void;
  onJump: (direction: "past" | "future", steps: number) => void;
  onClear: () => void;
}

type HistoryRow = {
  id: string;
  direction: "current" | "past" | "future";
  steps: number;
  event: WorkflowHistoryEvent | null;
  meta?: WorkflowHistoryStep["meta"];
};

/** Draws the Lucide Undo path without adding another icon package to app-shell. */
function LucideUndo(props: SVGProps<SVGSVGElement>) {
  return (
    <svg
      {...props}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.75"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M9 14 4 9l5-5" />
      <path d="M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5v0a5.5 5.5 0 0 1-5.5 5.5H11" />
    </svg>
  );
}

/** Draws the Lucide Redo path without adding another icon package to app-shell. */
function LucideRedo(props: SVGProps<SVGSVGElement>) {
  return (
    <svg
      {...props}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.75"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="m15 14 5-5-5-5" />
      <path d="M20 9H9.5A5.5 5.5 0 0 0 4 14.5v0A5.5 5.5 0 0 0 9.5 20H13" />
    </svg>
  );
}

/** Draws the requested Lucide List Clock icon without adding another package. */
function LucideListClock(props: SVGProps<SVGSVGElement>) {
  return (
    <svg
      {...props}
      width="24"
      height="24"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.75"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={`lucide lucide-list-clock-icon lucide-list-clock ${props.className ?? ""}`}
      aria-hidden="true"
    >
      <path d="M16 13v2.2l1.6 1" />
      <path d="M3 12h3.458" />
      <path d="M3 19h3.832" />
      <path d="M3 5h18" />
      <circle cx="16" cy="15" r="6" />
    </svg>
  );
}

/** Renders the session undo/redo buttons and the Dify-inspired change history list. */
export function WorkflowHistoryControls({
  canUndo,
  canRedo,
  past,
  future,
  currentEvent,
  currentMeta,
  readOnly,
  onUndo,
  onRedo,
  onJump,
  onClear,
}: WorkflowHistoryControlsProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const historyRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) {
      return;
    }
    /** Dismisses the panel when focus moves back to the canvas or surrounding editor. */
    function dismissOnOutsidePointerDown(event: PointerEvent): void {
      const target = event.target;
      if (target instanceof Node && !historyRef.current?.contains(target)) {
        setOpen(false);
      }
    }
    /** Supports the familiar keyboard dismissal path without adding another visible control. */
    function dismissOnEscape(event: KeyboardEvent): void {
      if (event.key === "Escape") {
        setOpen(false);
      }
    }
    window.addEventListener("pointerdown", dismissOnOutsidePointerDown);
    window.addEventListener("keydown", dismissOnEscape);
    return () => {
      window.removeEventListener("pointerdown", dismissOnOutsidePointerDown);
      window.removeEventListener("keydown", dismissOnEscape);
    };
  }, [open]);

  const rows = useMemo<HistoryRow[]>(
    () => [
      ...future.map((step, index) => ({
        id: `future-${step.id}`,
        direction: "future" as const,
        // Future is newest-first because each undo appends the operation that
        // was just left. Keep that order so the panel stays newest-to-oldest.
        steps: future.length - index,
        event: step.event,
        meta: step.meta,
      })),
      {
        id: "current",
        direction: "current",
        steps: 0,
        event: currentEvent,
        meta: currentMeta,
      },
      ...past
        .slice()
        .reverse()
        .map((step, index) => ({
          id: `past-${step.id}`,
          direction: "past" as const,
          steps: index + 1,
          // A past snapshot is the state before its own edit, so its label is
          // the preceding edit (or the session baseline for the oldest row).
          event: past[past.length - index - 2]?.event ?? null,
          meta: past[past.length - index - 2]?.meta,
        })),
    ],
    [currentEvent, currentMeta, future, past],
  );

  /** Converts an internal event into stable, localized product language. */
  function eventLabel(
    event: WorkflowHistoryEvent | null,
    meta?: WorkflowHistoryStep["meta"],
  ): string {
    if (event === null) {
      return t("settings.workflow.historySessionStart");
    }
    const labels: Record<WorkflowHistoryEvent, string> = {
      "node.add": t("settings.workflow.historyEventNodeAdd"),
      "annotation.add": t("settings.workflow.historyEventAnnotationAdd"),
      "node.delete": t("settings.workflow.historyEventNodeDelete"),
      "edge.delete": t("settings.workflow.historyEventEdgeDelete"),
      "edge.connect": t("settings.workflow.historyEventEdgeConnect"),
      "edge.reconnect": t("settings.workflow.historyEventEdgeReconnect"),
      "node.move": t("settings.workflow.historyEventNodeMove"),
      "iteration.resize": t("settings.workflow.historyEventIterationResize"),
      "layout.organize": t("settings.workflow.historyEventOrganize"),
      "node.edit": t("settings.workflow.historyEventNodeEdit"),
      "annotation.edit": t("settings.workflow.historyEventAnnotationEdit"),
      "workflow.stages": t("settings.workflow.stageEdit"),
      "workflow.variables": t("settings.workflow.historyEventVariables"),
      "workflow.rename": t("settings.workflow.historyEventRename"),
    };
    const subject = meta?.subject ?? meta?.nodeTitle;
    if (subject !== undefined && subject !== "") {
      return `${labels[event]}：${subject}`;
    }
    return labels[event];
  }

  /** Handles a row click while keeping the current state row non-interactive. */
  function selectRow(row: HistoryRow): void {
    if (readOnly || row.direction === "current") {
      return;
    }
    onJump(row.direction, row.steps);
  }

  return (
    <div
      ref={historyRef}
      className="pointer-events-auto relative flex h-10 items-center gap-0.5 rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)]/95 p-1 shadow-[var(--wf-shadow-floating)] backdrop-blur-md"
    >
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-8 rounded-[var(--wf-radius-control)]"
        disabled={readOnly || !canUndo}
        aria-label={t("settings.workflow.undo")}
        title={t("settings.workflow.undo")}
        onClick={onUndo}
      >
        <LucideUndo className="size-4" />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-8 rounded-[var(--wf-radius-control)]"
        disabled={readOnly || !canRedo}
        aria-label={t("settings.workflow.redo")}
        title={t("settings.workflow.redo")}
        onClick={onRedo}
      >
        <LucideRedo className="size-4" />
      </Button>
      <div className="mx-0.5 h-5 w-px bg-border/70" aria-hidden />
      <Button
        variant={open ? "secondary" : "ghost"}
        size="icon-sm"
        className="size-8 rounded-[var(--wf-radius-control)]"
        disabled={readOnly && past.length === 0 && future.length === 0}
        aria-label={t("settings.workflow.changeHistory")}
        title={t("settings.workflow.changeHistory")}
        onClick={() => setOpen((value) => !value)}
      >
        <LucideListClock className="size-4" />
      </Button>
      {open && (
        <div className="absolute bottom-12 left-0 z-50 w-76 overflow-hidden rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-popover text-popover-foreground shadow-[var(--wf-shadow-floating)]">
          <div className="border-b border-border/70 px-3 py-2.5">
            <h3 className="text-[12.5px] font-semibold">
              {t("settings.workflow.changeHistory")}
            </h3>
          </div>
          <div className="max-h-72 space-y-0.5 overflow-y-auto p-1.5">
            {rows.map((row) => {
              const current = row.direction === "current";
              const label = eventLabel(row.event, row.meta);
              const description = current
                ? t("settings.workflow.historyCurrent")
                : row.direction === "past"
                  ? t("settings.workflow.historyStepsBack", {
                      count: row.steps,
                    })
                  : t("settings.workflow.historyStepsForward", {
                      count: row.steps,
                    });
              const rowLabel = `${label}（${description}）`;
              return (
                <button
                  key={row.id}
                  type="button"
                  className={`flex min-h-[30px] w-full items-center rounded-[var(--wf-radius-chip)] px-2.5 py-1.5 text-left text-[12px] transition-colors ${
                    current
                      ? "bg-[var(--wf-accent-soft)] font-medium text-foreground"
                      : "hover:bg-accent hover:text-accent-foreground"
                  }`}
                  disabled={readOnly || current}
                  onClick={() => selectRow(row)}
                  title={rowLabel}
                >
                  <span className="truncate">{rowLabel}</span>
                </button>
              );
            })}
          </div>
          <div className="border-t border-border/70 p-1.5">
            <Button
              variant="ghost"
              size="sm"
              className="w-full justify-start text-xs"
              disabled={readOnly || (!canUndo && !canRedo)}
              onClick={onClear}
            >
              {t("settings.workflow.historyClear")}
            </Button>
            <p className="px-2 pb-1 pt-1.5 text-[11px] leading-4 text-muted-foreground">
              {t("settings.workflow.historyHint")}
            </p>
          </div>
        </div>
      )}
    </div>
  );
}

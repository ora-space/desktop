import type { CSSProperties, HTMLAttributes, ReactNode } from "react";
import { cn } from "@ora/ui";
import { WORKFLOW_NODE_WIDTH, type WorkflowNodeKind } from "@ora/workflow-mock";
import { getNodeMetadata } from "./metadata";
import "./stage-surface.css";

/** Visual density shared by editor cards and run overlays. */
export type WorkflowNodeCardDensity = "editor" | "run" | "stage" | "compact";

export interface WorkflowNodeCardShellProps extends Omit<
  HTMLAttributes<HTMLElement>,
  "title" | "children"
> {
  kind: WorkflowNodeKind;
  title: string;
  description: string;
  kindLabel: string;
  ariaLabel: string;
  density?: WorkflowNodeCardDensity;
  selected?: boolean;
  width?: number;
  /** Extra frame classes (e.g. run status rings) without forking the shell. */
  frameClassName?: string;
  style?: CSSProperties;
  /** Overlay on the kind icon (status dot, etc.). */
  iconAccessory?: ReactNode;
  /** Compact marker rendered immediately after the node title. */
  titleAccessory?: ReactNode;
  /** Trailing chips in the title row (status badge, etc.). */
  headerAccessory?: ReactNode;
  /** Far-right header control (delete in editor). */
  headerEnd?: ReactNode;
  /** Bottom bar (model/id in editor, metrics in run). */
  footer?: ReactNode;
  /** Replaces the default description block when set. */
  body?: ReactNode;
  /** Read-only details rendered at the full card width beneath the header. */
  details?: ReactNode;
  /** Layout classes for the full-width details slot. */
  detailsClassName?: string;
  targetHandle?: ReactNode;
  sourceHandle?: ReactNode;
  /** Applies a low-intensity stage color while keeping status styling independent. */
  stageSurface?: {
    color: string;
    tone: "editor" | "run" | "container";
  };
}

const DENSITY: Record<
  WorkflowNodeCardDensity,
  {
    radius: string;
    iconBox: string;
    iconSize: string;
    title: string;
    description: string;
    kindChip: string;
    headerPad: string;
    detailsPad: string;
    footerPad: string;
    gap: string;
  }
> = {
  editor: {
    radius: "rounded-[var(--wf-radius-card)]",
    iconBox: "size-7 rounded-[7px]",
    iconSize: "size-4",
    title:
      "font-sans text-[13px] leading-[1.35] font-semibold tracking-[-0.005em]",
    description:
      "mt-1 line-clamp-2 text-[11.5px] leading-[1.45] text-muted-foreground",
    kindChip:
      "rounded-[var(--wf-radius-chip)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-1.5 py-0.5 text-[11px] leading-tight font-medium text-muted-foreground",
    headerPad: "px-3 py-2.5",
    detailsPad: "px-3 pt-2.5 pb-3",
    footerPad:
      "flex items-center justify-between border-t border-border/60 px-3 py-2 text-[11px] leading-4 text-muted-foreground",
    gap: "gap-2.5",
  },
  run: {
    radius: "rounded-[var(--wf-radius-card)]",
    iconBox: "size-7 rounded-[7px]",
    iconSize: "size-3.5",
    title: "font-sans text-[12.5px] leading-[1.35] font-semibold",
    description:
      "mt-1 line-clamp-2 text-[11px] leading-4 text-muted-foreground",
    kindChip:
      "rounded-[var(--wf-radius-chip)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-1.5 py-0.5 text-[11px] leading-tight font-medium text-muted-foreground",
    headerPad: "px-3 py-2.5",
    detailsPad: "px-3 pt-2 pb-2.5",
    footerPad:
      "border-t border-border/60 px-3 py-1.5 text-[11px] leading-4 text-muted-foreground",
    gap: "gap-2",
  },
  stage: {
    radius: "rounded-[var(--wf-radius-container)]",
    iconBox: "size-10 rounded-[10px]",
    iconSize: "size-5",
    title:
      "font-sans text-[15px] leading-[1.35] font-semibold tracking-[-0.015em]",
    description: "mt-1.5 text-[13px] leading-5 text-muted-foreground",
    kindChip:
      "rounded-[var(--wf-radius-chip)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-1.5 py-0.5 text-[11px] leading-tight font-medium text-muted-foreground",
    headerPad: "px-5 pt-4 pb-3",
    detailsPad: "px-5 pt-3.5 pb-4",
    footerPad: "border-t border-border/60 px-5 py-3",
    gap: "gap-3.5",
  },
  compact: {
    radius: "rounded-[var(--wf-radius-card)]",
    iconBox: "size-8 rounded-[8px]",
    iconSize: "size-4",
    title: "font-sans text-[13px] leading-[1.35] font-semibold",
    description:
      "mt-1 line-clamp-2 text-[11.5px] leading-4 text-muted-foreground",
    kindChip:
      "rounded-[var(--wf-radius-chip)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-1.5 py-0.5 text-[11px] leading-tight font-medium text-muted-foreground",
    headerPad: "px-3.5 py-3",
    detailsPad: "px-3.5 pt-2.5 pb-3",
    footerPad:
      "border-t border-border/60 px-3.5 py-2 text-[11px] leading-4 text-muted-foreground",
    gap: "gap-2.5",
  },
};

/**
 * Shared workflow node chrome for settings + run UIs.
 * Callers pass Handles / actions through slots so interaction stays local.
 */
export function WorkflowNodeCardShell({
  kind,
  title,
  description,
  kindLabel,
  ariaLabel,
  density = "editor",
  selected = false,
  width,
  className,
  frameClassName,
  style,
  iconAccessory,
  titleAccessory,
  headerAccessory,
  headerEnd,
  footer,
  body,
  details,
  detailsClassName,
  targetHandle,
  sourceHandle,
  stageSurface,
  ...articleProps
}: WorkflowNodeCardShellProps) {
  const metadata = getNodeMetadata(kind);
  const Icon = metadata.icon;
  const tokens = DENSITY[density];
  const resolvedWidth =
    width ??
    (density === "editor" || density === "run"
      ? WORKFLOW_NODE_WIDTH
      : undefined);

  return (
    <article
      {...articleProps}
      data-workflow-node-chrome={density}
      data-workflow-stage-surface={stageSurface?.tone}
      className={cn(
        "group/workflow-node relative border bg-[var(--wf-surface-card)] shadow-[var(--wf-shadow-card)] outline-none transition-[border-color,box-shadow] duration-150 ease-[var(--wf-ease-out)]",
        tokens.radius,
        selected
          ? "border-[color:var(--wf-accent)] shadow-[var(--wf-shadow-card-hover)] ring-2 ring-[color:var(--wf-accent-ring)]"
          : "border-[color:var(--wf-border-subtle)]",
        density === "editor" &&
          !selected &&
          "hover:border-[color:var(--wf-border-hover)] hover:shadow-[var(--wf-shadow-card-hover)]",
        frameClassName,
        className,
      )}
      style={{
        ...(stageSurface
          ? ({ "--workflow-stage-color": stageSurface.color } as CSSProperties)
          : undefined),
        ...(resolvedWidth !== undefined ? { width: resolvedWidth } : undefined),
        ...style,
      }}
      aria-label={ariaLabel}
    >
      {targetHandle}
      <div className={cn("flex items-start", tokens.gap, tokens.headerPad)}>
        <span
          className={cn(
            "relative flex shrink-0 items-center justify-center",
            tokens.iconBox,
            metadata.tone,
          )}
        >
          <Icon className={tokens.iconSize} stroke={1.85} />
          {iconAccessory}
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <h4 className={cn("min-w-0 truncate", tokens.title)}>{title}</h4>
            {titleAccessory}
            {kindLabel.trim() !== "" && (
              <span className={tokens.kindChip}>{kindLabel}</span>
            )}
            {headerAccessory}
          </div>
          {body ??
            (description.trim() !== "" ? (
              <p className={tokens.description}>{description}</p>
            ) : null)}
        </div>
        {headerEnd}
      </div>
      {details !== undefined && details !== null && (
        <>
          {density === "editor" && (
            <div className="border-t border-border/60" />
          )}
          <div className={cn(tokens.detailsPad, detailsClassName)}>
            {details}
          </div>
        </>
      )}
      {footer !== undefined && footer !== null && (
        <div className={tokens.footerPad}>{footer}</div>
      )}
      {sourceHandle}
    </article>
  );
}

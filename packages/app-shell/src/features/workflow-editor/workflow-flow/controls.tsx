import { useEffect, useEffectEvent, useState } from "react";
import type { WorkflowNodeFocusRequest } from "../workflow-editor-store";
import { useTranslation } from "react-i18next";
import {
  useReactFlow,
  useStore,
  useStoreApi,
  useViewport,
} from "@xyflow/react";
import {
  IconArrowsMaximize,
  IconFocusCentered,
  IconLayoutSidebarRightExpand,
  IconMinus,
  IconPlus,
} from "@tabler/icons-react";
import { Button } from "@ora/ui";
import {
  MAX_WORKFLOW_ZOOM,
  MIN_WORKFLOW_ZOOM,
} from "../../workflow-node-chrome/viewport";
import { unionScreenBox, viewportDeltaToCenter } from "./scroll-geometry";

interface WorkflowCanvasControlsProps {
  defaultViewport: { x: number; y: number; zoom: number };
  /** When true, renders in normal flow inside a shared bottom bar instead of absolute bottom-right. */
  inline?: boolean;
}

interface WorkflowCanvasInspectorRestoreProps {
  onExpandInspector: () => void;
}

/**
 * Pans the current zoom so the selected card sits in the middle of the canvas.
 * Uses the rendered card when available and the absolute flow position when
 * virtualization has unmounted it.
 */
export function WorkflowScrollSelectedNode({
  onRevealHiddenSelection,
  focusRequest,
  focusNodeIds,
  onFocusComplete,
}: {
  focusRequest?: WorkflowNodeFocusRequest | null;
  focusNodeIds?: readonly string[];
  onFocusComplete?: (request: WorkflowNodeFocusRequest) => void;
  /** Expands collapsed frames that are hiding the cards about to be centered. */
  onRevealHiddenSelection?: (ids: readonly string[]) => void;
}) {
  const { t } = useTranslation();
  const selectedIds = useStore((state) =>
    state.nodes
      .filter((node) => node.selected)
      .map((node) => node.id)
      .join("\0"),
  );
  const { getViewport, setViewport, fitView, getInternalNode } = useReactFlow();
  const store = useStoreApi();
  const focusNodes = useEffectEvent((request: WorkflowNodeFocusRequest) => {
    const targetIds = focusNodeIds ?? [];
    if (targetIds.length === 0) {
      onFocusComplete?.(request);
      return;
    }
    // The editor has already revealed any hidden target ancestors in session-only presentation.
    let frame = 0;
    let cancelled = false;
    const frameNodes = async (attempt: number): Promise<void> => {
      if (cancelled) return;
      // fitView can report success for a subset of measured nodes. Wait for the
      // newly revealed region members as well, instead of stopping at a partial fit.
      const measuredIds = targetIds.filter((id) => {
        const measured = getInternalNode(id)?.measured;
        return (measured?.width ?? 0) > 0 && (measured?.height ?? 0) > 0;
      });
      if (measuredIds.length !== targetIds.length && attempt < 60) {
        frame = requestAnimationFrame(() => void frameNodes(attempt + 1));
        return;
      }
      if (measuredIds.length === 0) {
        onFocusComplete?.(request);
        return;
      }
      const fitted = await fitView({
        nodes: measuredIds.map((id) => ({ id })),
        duration: 220,
        maxZoom: 1,
        minZoom: MIN_WORKFLOW_ZOOM,
        padding: 0.16,
      });
      if (cancelled) return;
      if (fitted === false && attempt < 60) {
        frame = requestAnimationFrame(() => void frameNodes(attempt + 1));
      } else {
        onFocusComplete?.(request);
      }
    };
    frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => void frameNodes(0));
    });
    return () => {
      cancelled = true;
      cancelAnimationFrame(frame);
    };
  });
  useEffect(() => {
    if (focusRequest) return focusNodes(focusRequest);
  }, [focusRequest]);
  // Closing the right-hand inspector clears the selection. Keep the last card
  // so the button can still bring it back. Updating state during render is the
  // supported way to remember a previous value without reading a ref.
  const [rememberedIds, setRememberedIds] = useState<string[]>([]);
  const liveIds = selectedIds === "" ? [] : selectedIds.split("\0");
  if (liveIds.length > 0 && rememberedIds.join("\0") !== selectedIds) {
    setRememberedIds(liveIds);
  }
  const ids = liveIds.length > 0 ? liveIds : rememberedIds;

  /** Pans to selected cards with a known position. */
  const panToIds = (targetIds: readonly string[]): boolean => {
    const pane = document.querySelector(".workflow-flow");
    if (!(pane instanceof HTMLElement)) return false;

    const paneRect = pane.getBoundingClientRect();
    const viewport = getViewport();
    const boxes = targetIds.flatMap((id) => {
      const card = pane.querySelector(
        `[data-workflow-node-id="${CSS.escape(id)}"]`,
      );
      const rect = card?.getBoundingClientRect();
      if (rect && (rect.width > 0 || rect.height > 0)) return [rect];

      const node = getInternalNode(id);
      if (!node || node.hidden) return [];
      const { x, y } = node.internals.positionAbsolute;
      const width = node.measured.width ?? node.width ?? node.initialWidth ?? 0;
      const height =
        node.measured.height ?? node.height ?? node.initialHeight ?? 0;
      return [
        {
          left: paneRect.left + viewport.x + x * viewport.zoom,
          top: paneRect.top + viewport.y + y * viewport.zoom,
          width: width * viewport.zoom,
          height: height * viewport.zoom,
        },
      ];
    });
    const target = unionScreenBox(boxes);
    if (target === null) return false;
    const delta = viewportDeltaToCenter(
      {
        left: paneRect.left,
        top: paneRect.top,
        width: paneRect.width,
        height: paneRect.height,
      },
      target,
    );
    void setViewport(
      {
        x: viewport.x + delta.x,
        y: viewport.y + delta.y,
        zoom: viewport.zoom,
      },
      { duration: 220 },
    );
    return true;
  };

  return (
    <Button
      type="button"
      variant="outline"
      size="sm"
      className="nopan nodrag nowheel relative z-20 h-7 rounded-full border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)]/95 px-3 text-[11.5px] font-medium shadow-[var(--wf-shadow-floating)] backdrop-blur-md dark:border-[color:var(--wf-border-subtle)] dark:bg-[var(--wf-surface-floating)]/95 dark:hover:bg-muted"
      disabled={ids.length === 0}
      title={ids.length === 0 ? t("settings.workflow.noSelection") : undefined}
      onPointerDown={(event) => {
        event.stopPropagation();
      }}
      onClick={() => {
        if (liveIds.length === 0) {
          store.getState().addSelectedNodes(ids);
        }
        const retry = (attempt: number): void => {
          if (panToIds(ids)) {
            return;
          }
          if (attempt === 0) {
            onRevealHiddenSelection?.(ids);
          }
          if (attempt >= 12) {
            return;
          }
          requestAnimationFrame(() => {
            retry(attempt + 1);
          });
        };
        retry(0);
      }}
    >
      {t("settings.workflow.scrollToSelectedNode")}
    </Button>
  );
}

/** Renders a compact Dify-style zoom group anchored to the canvas bottom-right or inline in the bottom bar. */
export function WorkflowCanvasControls({
  defaultViewport,
  inline = false,
}: WorkflowCanvasControlsProps) {
  const { t } = useTranslation();
  const { fitView, setViewport, zoomTo } = useReactFlow();
  const { zoom } = useViewport();

  return (
    <div
      data-workflow-controls
      data-workflow-viewport-controls
      className={
        inline
          ? "pointer-events-auto flex h-10 w-fit items-center gap-0.5 rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)]/95 p-1 shadow-[var(--wf-shadow-floating)] backdrop-blur-md"
          : "pointer-events-auto absolute bottom-3 right-3 z-40 flex h-10 w-fit items-center gap-0.5 rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)]/95 p-1 shadow-[var(--wf-shadow-floating)] backdrop-blur-md"
      }
      aria-label={t("settings.workflow.canvasControls")}
      aria-orientation="horizontal"
      role="toolbar"
    >
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-8 rounded-[var(--wf-radius-control)]"
        aria-label={t("settings.workflow.zoomOut")}
        disabled={zoom <= MIN_WORKFLOW_ZOOM}
        onClick={() => {
          void zoomTo(zoom - 0.1);
        }}
      >
        <IconMinus />
      </Button>
      <span
        className="flex h-8 min-w-11 items-center justify-center px-1 text-[11.5px] font-medium tabular-nums text-muted-foreground"
        aria-live="polite"
      >
        {Math.round(zoom * 100)}%
      </span>
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-8 rounded-[var(--wf-radius-control)]"
        aria-label={t("settings.workflow.zoomIn")}
        disabled={zoom >= MAX_WORKFLOW_ZOOM}
        onClick={() => {
          void zoomTo(zoom + 0.1);
        }}
      >
        <IconPlus />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-8 rounded-[var(--wf-radius-control)]"
        aria-label={t("settings.workflow.fitView")}
        onClick={() => {
          void fitView({
            duration: 220,
            maxZoom: 1,
            minZoom: MIN_WORKFLOW_ZOOM,
            padding: 0.16,
          });
        }}
      >
        <IconArrowsMaximize />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-8 rounded-[var(--wf-radius-control)]"
        aria-label={t("settings.workflow.resetView")}
        onClick={() => {
          void setViewport(defaultViewport, { duration: 180 });
        }}
      >
        <IconFocusCentered />
      </Button>
      <span className="sr-only">{t("settings.workflow.canvasHint")}</span>
    </div>
  );
}

/** Restores a collapsed inspector from the same top chrome row as zoom and version status. */
export function WorkflowCanvasInspectorRestore({
  onExpandInspector,
}: WorkflowCanvasInspectorRestoreProps) {
  const { t } = useTranslation();

  return (
    <div
      data-workflow-controls
      className="flex h-9 items-center rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)]/95 p-0.5 shadow-[var(--wf-shadow-floating)] backdrop-blur-md"
    >
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-8 rounded-[var(--wf-radius-chip)]"
        aria-label={t("settings.workflow.expandConfiguration")}
        onClick={onExpandInspector}
      >
        <IconLayoutSidebarRightExpand />
      </Button>
    </div>
  );
}

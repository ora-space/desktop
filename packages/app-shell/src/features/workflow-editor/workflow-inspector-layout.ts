/** Default width of the workflow node inspector on desktop-sized windows. */
export const DEFAULT_WORKFLOW_INSPECTOR_WIDTH = 440;
/** Minimum usable inspector width before user drag fades toward collapse. */
export const MIN_WORKFLOW_INSPECTOR_WIDTH = 240;
/** Maximum width allowed when dragging the workflow inspector wider. */
export const MAX_WORKFLOW_INSPECTOR_WIDTH = 640;
/** Dragging narrower than this threshold collapses the inspector on release. */
export const WORKFLOW_INSPECTOR_COLLAPSE_THRESHOLD = 180;
/** Lower bound of the opacity fade when manually dragging the inspector shut. */
export const WORKFLOW_INSPECTOR_FADE_START = 120;
/** Minimum canvas width preserved on regular windows alongside the inspector. */
export const MIN_WORKFLOW_CANVAS_WIDTH = 360;
/** Lower bound for canvas width on compact or zoomed-in windows. */
export const MIN_COMPACT_WORKFLOW_CANVAS_WIDTH = 200;
/** Thin strip along canvas borders reserved for resizable panel handles. */
export const CANVAS_PANEL_RESIZE_GUARD_PX = 12;
/** Buffer strip outside the inspector's left edge that absorbs misclicks on blank canvas. */
export const INSPECTOR_EDGE_BUFFER_PX = 32;

const COMPACT_CANVAS_MIN_RATIO = 0.45;
const INSPECTOR_EDGE_BUFFER_MAX_RATIO = 0.12;

export interface HorizontalBounds {
  left: number;
  right: number;
  width: number;
}

/**
 * Computes the canvas minimum width for the current editor container.
 * Preserves 360px on normal windows while scaling gracefully on narrow or zoomed views
 * so neither the canvas nor the inspector becomes crushed.
 */
export function resolveWorkflowCanvasMinWidth(containerWidth: number): number {
  if (containerWidth <= 0) {
    return MIN_WORKFLOW_CANVAS_WIDTH;
  }
  const proportional = Math.floor(containerWidth * COMPACT_CANVAS_MIN_RATIO);
  return Math.min(
    containerWidth,
    Math.max(
      MIN_COMPACT_WORKFLOW_CANVAS_WIDTH,
      Math.min(MIN_WORKFLOW_CANVAS_WIDTH, proportional),
    ),
  );
}

/**
 * Resolves the target inspector width for the current editor container while
 * preserving the user's preferred width once space becomes available again.
 */
export function resolveWorkflowInspectorWidth(
  preferredWidth: number,
  containerWidth: number,
): number {
  const clampedPreferred = Math.max(
    MIN_WORKFLOW_INSPECTOR_WIDTH,
    Math.min(MAX_WORKFLOW_INSPECTOR_WIDTH, Math.round(preferredWidth)),
  );
  if (containerWidth <= 0) {
    return clampedPreferred;
  }
  const availableForInspector = Math.max(
    0,
    Math.floor(containerWidth - resolveWorkflowCanvasMinWidth(containerWidth)),
  );
  if (availableForInspector <= 0) {
    return 0;
  }
  return Math.min(clampedPreferred, availableForInspector);
}

/**
 * Computes inspector content opacity. Stable expanded layouts (including when
 * clamped below MIN_WORKFLOW_INSPECTOR_WIDTH on narrow viewports) stay fully
 * opaque; fade only applies while the user drags toward collapse or during a
 * collapse animation.
 */
export function resolveWorkflowInspectorOpacity(options: {
  visualWidth: number;
  collapsed: boolean;
  fading: boolean;
}): number {
  if (options.collapsed) {
    return 0;
  }
  if (!options.fading) {
    return 1;
  }
  return Math.max(
    0,
    Math.min(
      1,
      (options.visualWidth - WORKFLOW_INSPECTOR_FADE_START) /
        (MIN_WORKFLOW_INSPECTOR_WIDTH - WORKFLOW_INSPECTOR_FADE_START),
    ),
  );
}

/** Converts a committed panel layout percentage into pixels when container width is known. */
export function resolveCommittedInspectorWidth(
  layoutPercentage: number | undefined,
  containerWidth: number,
  separatorWidth = 0,
): number | null {
  const availableWidth = containerWidth - Math.max(0, separatorWidth);
  if (
    typeof layoutPercentage !== "number" ||
    !Number.isFinite(layoutPercentage) ||
    layoutPercentage < 0 ||
    availableWidth <= 0
  ) {
    return null;
  }
  return Math.round((layoutPercentage / 100) * availableWidth);
}

/**
 * Settles a user-initiated inspector resize: widths at or above the usable
 * minimum update the stored preference, while undersized widths snap either
 * shut or back to the minimum without overwriting the preference.
 */
export function settleWorkflowInspectorResize(
  preferredWidth: number,
  measuredWidth: number,
): { preferredWidth: number; snapToWidth: number | null } {
  if (measuredWidth >= MIN_WORKFLOW_INSPECTOR_WIDTH) {
    return {
      preferredWidth: Math.min(
        MAX_WORKFLOW_INSPECTOR_WIDTH,
        Math.round(measuredWidth),
      ),
      snapToWidth: null,
    };
  }
  if (measuredWidth <= 0) {
    return { preferredWidth, snapToWidth: null };
  }
  return {
    preferredWidth,
    snapToWidth:
      measuredWidth < WORKFLOW_INSPECTOR_COLLAPSE_THRESHOLD
        ? 0
        : MIN_WORKFLOW_INSPECTOR_WIDTH,
  };
}

/**
 * Returns the width of the right-edge blank-canvas buffer adjacent to an open
 * inspector, bounded proportionally so narrow/zoomed canvases stay clickable.
 */
export function resolveInspectorEdgeBufferPx(
  canvasWidth: number,
  inspectorOpen: boolean,
): number {
  if (!inspectorOpen || canvasWidth <= CANVAS_PANEL_RESIZE_GUARD_PX * 2) {
    return CANVAS_PANEL_RESIZE_GUARD_PX;
  }
  return Math.max(
    CANVAS_PANEL_RESIZE_GUARD_PX,
    Math.min(
      INSPECTOR_EDGE_BUFFER_PX,
      Math.floor(canvasWidth * INSPECTOR_EDGE_BUFFER_MAX_RATIO),
    ),
  );
}

/** Reports whether a pointer X coordinate sits inside either panel-resize edge guard. */
export function isPointInCanvasResizeGuard(
  clientX: number,
  bounds: HorizontalBounds,
): boolean {
  if (bounds.width <= CANVAS_PANEL_RESIZE_GUARD_PX * 2) {
    return false;
  }
  const nearestHorizontalEdge = Math.min(
    clientX - bounds.left,
    bounds.right - clientX,
  );
  return nearestHorizontalEdge <= CANVAS_PANEL_RESIZE_GUARD_PX;
}

/** Reports whether a pointer X coordinate sits inside the open inspector's left-edge buffer. */
export function isPointInInspectorEdgeBuffer(
  clientX: number,
  bounds: HorizontalBounds,
  inspectorOpen: boolean,
): boolean {
  if (!inspectorOpen || bounds.width <= CANVAS_PANEL_RESIZE_GUARD_PX * 2) {
    return false;
  }
  const bufferPx = resolveInspectorEdgeBufferPx(bounds.width, true);
  return clientX >= bounds.left && bounds.right - clientX <= bufferPx;
}

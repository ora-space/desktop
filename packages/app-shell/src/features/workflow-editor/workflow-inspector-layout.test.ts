import { describe, expect, it } from "vitest";
import {
  CANVAS_PANEL_RESIZE_GUARD_PX,
  DEFAULT_WORKFLOW_INSPECTOR_WIDTH,
  INSPECTOR_EDGE_BUFFER_PX,
  MAX_WORKFLOW_INSPECTOR_WIDTH,
  MIN_COMPACT_WORKFLOW_CANVAS_WIDTH,
  MIN_WORKFLOW_CANVAS_WIDTH,
  MIN_WORKFLOW_INSPECTOR_WIDTH,
  isPointInCanvasResizeGuard,
  isPointInInspectorEdgeBuffer,
  resolveCommittedInspectorWidth,
  resolveInspectorEdgeBufferPx,
  resolveWorkflowCanvasMinWidth,
  resolveWorkflowInspectorOpacity,
  resolveWorkflowInspectorWidth,
  settleWorkflowInspectorResize,
} from "./workflow-inspector-layout";

describe("workflow-inspector-layout", () => {
  it("uses a wider default and upper bound while preserving regular canvas minimum", () => {
    expect(DEFAULT_WORKFLOW_INSPECTOR_WIDTH).toBe(440);
    expect(MAX_WORKFLOW_INSPECTOR_WIDTH).toBe(640);
    expect(resolveWorkflowCanvasMinWidth(960)).toBe(MIN_WORKFLOW_CANVAS_WIDTH);
    expect(
      resolveWorkflowInspectorWidth(DEFAULT_WORKFLOW_INSPECTOR_WIDTH, 960),
    ).toBe(440);
    expect(
      resolveWorkflowInspectorWidth(MAX_WORKFLOW_INSPECTOR_WIDTH, 1280),
    ).toBe(640);
  });

  it("scales canvas minimum and clamps inspector smoothly on narrow or zoomed windows", () => {
    // 900px min desktop window with 320px sidebar -> 580px editor width.
    expect(resolveWorkflowCanvasMinWidth(580)).toBe(261);
    expect(
      resolveWorkflowInspectorWidth(DEFAULT_WORKFLOW_INSPECTOR_WIDTH, 580),
    ).toBe(319);

    // Zoomed-in 480px editor width keeps both canvas and inspector usable.
    expect(resolveWorkflowCanvasMinWidth(480)).toBe(216);
    expect(
      resolveWorkflowInspectorWidth(DEFAULT_WORKFLOW_INSPECTOR_WIDTH, 480),
    ).toBe(264);

    // Very compact container floors canvas at MIN_COMPACT_WORKFLOW_CANVAS_WIDTH.
    expect(resolveWorkflowCanvasMinWidth(400)).toBe(
      MIN_COMPACT_WORKFLOW_CANVAS_WIDTH,
    );
    expect(
      resolveWorkflowInspectorWidth(DEFAULT_WORKFLOW_INSPECTOR_WIDTH, 400),
    ).toBe(200);

    // Preferred width is clamped to [MIN, MAX] when layout has not measured yet.
    expect(resolveWorkflowInspectorWidth(120, 0)).toBe(
      MIN_WORKFLOW_INSPECTOR_WIDTH,
    );
    expect(resolveWorkflowInspectorWidth(900, 0)).toBe(
      MAX_WORKFLOW_INSPECTOR_WIDTH,
    );
  });

  it("reserves a bounded right-edge buffer only while the inspector is open", () => {
    expect(resolveInspectorEdgeBufferPx(600, false)).toBe(
      CANVAS_PANEL_RESIZE_GUARD_PX,
    );
    expect(resolveInspectorEdgeBufferPx(600, true)).toBe(
      INSPECTOR_EDGE_BUFFER_PX,
    );
    // Narrow/zoomed canvas caps the buffer proportionally so blank clicks still work.
    expect(resolveInspectorEdgeBufferPx(200, true)).toBe(24);
    expect(resolveInspectorEdgeBufferPx(100, true)).toBe(
      CANVAS_PANEL_RESIZE_GUARD_PX,
    );
  });

  it("detects edge guard and inspector buffer coordinates accurately", () => {
    const bounds = { left: 100, right: 700, width: 600 };

    expect(isPointInCanvasResizeGuard(106, bounds)).toBe(true);
    expect(isPointInCanvasResizeGuard(694, bounds)).toBe(true);
    expect(isPointInCanvasResizeGuard(680, bounds)).toBe(false);

    expect(isPointInInspectorEdgeBuffer(694, bounds, true)).toBe(true);
    expect(isPointInInspectorEdgeBuffer(675, bounds, true)).toBe(true);
    expect(isPointInInspectorEdgeBuffer(668, bounds, true)).toBe(true);
    expect(isPointInInspectorEdgeBuffer(667, bounds, true)).toBe(false);
    expect(isPointInInspectorEdgeBuffer(675, bounds, false)).toBe(false);

    // Unmeasured jsdom bounds never falsely block clicks.
    const unmeasured = { left: 0, right: 0, width: 0 };
    expect(isPointInCanvasResizeGuard(0, unmeasured)).toBe(false);
    expect(isPointInInspectorEdgeBuffer(0, unmeasured, true)).toBe(false);
  });

  it("keeps clamped expanded inspectors fully opaque and fades only during drag or collapse", () => {
    // Stable expanded inspector clamped below MIN_WORKFLOW_INSPECTOR_WIDTH stays fully visible.
    expect(
      resolveWorkflowInspectorOpacity({
        visualWidth: 200,
        collapsed: false,
        fading: false,
      }),
    ).toBe(1);
    expect(
      resolveWorkflowInspectorOpacity({
        visualWidth: 100,
        collapsed: false,
        fading: false,
      }),
    ).toBe(1);

    // Collapsed inspector is hidden.
    expect(
      resolveWorkflowInspectorOpacity({
        visualWidth: 0,
        collapsed: true,
        fading: false,
      }),
    ).toBe(0);

    // Active drag or collapse animation fades between 240px and 120px.
    expect(
      resolveWorkflowInspectorOpacity({
        visualWidth: 240,
        collapsed: false,
        fading: true,
      }),
    ).toBe(1);
    expect(
      resolveWorkflowInspectorOpacity({
        visualWidth: 180,
        collapsed: false,
        fading: true,
      }),
    ).toBe(0.5);
    expect(
      resolveWorkflowInspectorOpacity({
        visualWidth: 120,
        collapsed: false,
        fading: true,
      }),
    ).toBe(0);
  });

  it("converts committed layout percentages and settles user resizes without clobbering preference", () => {
    expect(resolveCommittedInspectorWidth(50, 960)).toBe(480);
    expect(resolveCommittedInspectorWidth(50, 960, 1)).toBe(480);
    expect(resolveCommittedInspectorWidth(50, 961, 1)).toBe(480);
    expect(resolveCommittedInspectorWidth(undefined, 960)).toBeNull();
    expect(resolveCommittedInspectorWidth(50, 0)).toBeNull();
    expect(resolveCommittedInspectorWidth(50, 1, 1)).toBeNull();

    // Valid widths update preference and cap at MAX_WORKFLOW_INSPECTOR_WIDTH.
    expect(settleWorkflowInspectorResize(440, 520)).toEqual({
      preferredWidth: 520,
      snapToWidth: null,
    });
    expect(settleWorkflowInspectorResize(440, 800)).toEqual({
      preferredWidth: MAX_WORKFLOW_INSPECTOR_WIDTH,
      snapToWidth: null,
    });

    // Undersized drags snap back to minimum or collapse without overwriting preference.
    expect(settleWorkflowInspectorResize(520, 200)).toEqual({
      preferredWidth: 520,
      snapToWidth: MIN_WORKFLOW_INSPECTOR_WIDTH,
    });
    expect(settleWorkflowInspectorResize(520, 150)).toEqual({
      preferredWidth: 520,
      snapToWidth: 0,
    });
    expect(settleWorkflowInspectorResize(520, 0)).toEqual({
      preferredWidth: 520,
      snapToWidth: null,
    });
  });
});

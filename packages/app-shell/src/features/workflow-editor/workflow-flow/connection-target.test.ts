import { afterEach, describe, expect, it, vi } from "vitest";
import { measureCandidateHandlePoint } from "./connection-target";

afterEach(() => {
  document.body.innerHTML = "";
});

/** Adds one handle element whose layout box is reported by jsdom stubs. */
function mountHandle(
  attribute: "data-workflow-input" | "data-workflow-output",
  nodeId: string,
  rect: { left: number; top: number; width: number; height: number },
): HTMLElement {
  const handle = document.createElement("div");
  handle.setAttribute(attribute, nodeId);
  document.body.append(handle);
  vi.spyOn(handle, "getBoundingClientRect").mockReturnValue({
    ...rect,
    right: rect.left + rect.width,
    bottom: rect.top + rect.height,
    x: rect.left,
    y: rect.top,
    toJSON: () => ({}),
  } as DOMRect);
  return handle;
}

describe("measureCandidateHandlePoint", () => {
  it("converts the measured input port center into flow coordinates", () => {
    // A loop container places its input port near the header, not on the card anchor line.
    mountHandle("data-workflow-input", "loop-1", {
      left: 100,
      top: 200,
      width: 10,
      height: 10,
    });
    const screenToFlowPosition = vi.fn((point: { x: number; y: number }) => ({
      x: (point.x - 20) / 0.8,
      y: (point.y - 40) / 0.8,
    }));

    const result = measureCandidateHandlePoint(
      "loop-1",
      "target",
      screenToFlowPosition,
    );

    expect(screenToFlowPosition).toHaveBeenCalledWith(
      { x: 105, y: 205 },
      { snapToGrid: false },
    );
    expect(result).toEqual({ x: 106.25, y: 206.25 });
  });

  it("reads the output handle when the candidate endpoint is a source", () => {
    mountHandle("data-workflow-input", "node-1", {
      left: 0,
      top: 0,
      width: 10,
      height: 10,
    });
    mountHandle("data-workflow-output", "node-1", {
      left: 248,
      top: 60,
      width: 10,
      height: 10,
    });

    const result = measureCandidateHandlePoint("node-1", "source", (p) => p);

    expect(result).toEqual({ x: 253, y: 65 });
  });

  it("returns null when the candidate port is not rendered", () => {
    const screenToFlowPosition = vi.fn(
      (point: { x: number; y: number }) => point,
    );

    expect(
      measureCandidateHandlePoint("missing", "target", screenToFlowPosition),
    ).toBeNull();
    expect(screenToFlowPosition).not.toHaveBeenCalled();
  });

  it("returns null when the port has no layout box", () => {
    mountHandle("data-workflow-input", "loop-1", {
      left: 0,
      top: 0,
      width: 0,
      height: 0,
    });

    expect(
      measureCandidateHandlePoint("loop-1", "target", (p) => p),
    ).toBeNull();
  });
});

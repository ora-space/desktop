import { afterEach, describe, expect, it, vi } from "vitest";
import {
  measureCandidateHandlePoint,
  nearestCandidateOutput,
} from "./connection-target";

afterEach(() => {
  document.body.innerHTML = "";
});

/** Adds one handle element whose layout box is reported by jsdom stubs. React
 * Flow omits `data-handleid` for an id-less port. */
function mountHandle(
  attribute: "data-workflow-input" | "data-workflow-output",
  nodeId: string,
  rect: { left: number; top: number; width: number; height: number },
  handleId: string | null = null,
): HTMLElement {
  const handle = document.createElement("div");
  handle.setAttribute(attribute, nodeId);
  if (handleId !== null) {
    handle.setAttribute("data-handleid", handleId);
  }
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
      null,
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

    const result = measureCandidateHandlePoint(
      "node-1",
      "source",
      (p) => p,
      null,
    );

    expect(result).toEqual({ x: 253, y: 65 });
  });

  it("measures the named branch port instead of the first rendered one", () => {
    mountHandle(
      "data-workflow-output",
      "condition-1",
      { left: 248, top: 60, width: 10, height: 10 },
      "case-1",
    );
    mountHandle(
      "data-workflow-output",
      "condition-1",
      { left: 248, top: 260, width: 10, height: 10 },
      "else",
    );

    expect(
      measureCandidateHandlePoint("condition-1", "source", (p) => p, "else"),
    ).toEqual({ x: 253, y: 265 });
    expect(
      measureCandidateHandlePoint("condition-1", "source", (p) => p, "case-1"),
    ).toEqual({ x: 253, y: 65 });
  });

  it("returns null when the named branch port is not rendered", () => {
    mountHandle(
      "data-workflow-output",
      "condition-1",
      { left: 248, top: 60, width: 10, height: 10 },
      "case-1",
    );

    expect(
      measureCandidateHandlePoint("condition-1", "source", (p) => p, "else"),
    ).toBeNull();
  });

  it("returns null when the candidate port is not rendered", () => {
    const screenToFlowPosition = vi.fn(
      (point: { x: number; y: number }) => point,
    );

    expect(
      measureCandidateHandlePoint(
        "missing",
        "target",
        screenToFlowPosition,
        null,
      ),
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
      measureCandidateHandlePoint("loop-1", "target", (p) => p, null),
    ).toBeNull();
  });
});

describe("nearestCandidateOutput", () => {
  it("picks the output port closest to the pointer and reports its handle id", () => {
    mountHandle(
      "data-workflow-output",
      "condition-1",
      { left: 248, top: 60, width: 10, height: 10 },
      "case-1",
    );
    mountHandle(
      "data-workflow-output",
      "condition-1",
      { left: 248, top: 260, width: 10, height: 10 },
      "else",
    );

    expect(nearestCandidateOutput("condition-1", { x: 400, y: 40 })).toEqual({
      id: "case-1",
      center: { x: 253, y: 65 },
    });
    expect(nearestCandidateOutput("condition-1", { x: 400, y: 250 })).toEqual({
      id: "else",
      center: { x: 253, y: 265 },
    });
  });

  it('preserves the literal string "null" as a branch id', () => {
    mountHandle(
      "data-workflow-output",
      "condition-1",
      { left: 248, top: 60, width: 10, height: 10 },
      "null",
    );

    expect(nearestCandidateOutput("condition-1", { x: 400, y: 40 })).toEqual({
      id: "null",
      center: { x: 253, y: 65 },
    });
    expect(
      measureCandidateHandlePoint("condition-1", "source", (p) => p, "null"),
    ).toEqual({ x: 253, y: 65 });
    expect(
      measureCandidateHandlePoint("condition-1", "source", (p) => p, null),
    ).toBeNull();
  });

  it("reports the id-less port of a single-output card", () => {
    mountHandle("data-workflow-output", "node-1", {
      left: 248,
      top: 60,
      width: 10,
      height: 10,
    });

    expect(nearestCandidateOutput("node-1", { x: 0, y: 0 })).toEqual({
      id: null,
      center: { x: 253, y: 65 },
    });
  });

  it("ignores ports without a layout box and cards without output ports", () => {
    mountHandle("data-workflow-output", "node-1", {
      left: 248,
      top: 60,
      width: 0,
      height: 0,
    });
    mountHandle("data-workflow-input", "node-2", {
      left: 0,
      top: 60,
      width: 10,
      height: 10,
    });

    expect(nearestCandidateOutput("node-1", { x: 0, y: 0 })).toBeNull();
    expect(nearestCandidateOutput("node-2", { x: 0, y: 0 })).toBeNull();
    expect(nearestCandidateOutput("missing", { x: 0, y: 0 })).toBeNull();
  });
});

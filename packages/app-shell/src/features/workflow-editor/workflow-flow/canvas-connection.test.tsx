import { act, fireEvent, render, waitFor } from "@testing-library/react";
import {
  Position,
  ReactFlowProvider,
  type Connection,
  type Edge,
  type Node,
} from "@xyflow/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  createMockWorkflowCapabilities,
  type WorkflowNodeData,
} from "@ora/workflow-mock";
import { appI18n } from "../../../i18n/i18n-instance";
import { AppI18nProvider } from "../../../i18n/i18n";
import { WorkflowCanvas } from "./canvas";
import type { WorkflowCanvasProps } from "./types";

const CANVAS_ZOOM = 0.8;
const ORIGIN_NODE_ID = "origin";
const CANDIDATE_NODE_ID = "candidate";
const TITLE_POINT = { clientX: 420, clientY: 40 };
const CANDIDATE_OUTPUT_RECT = {
  left: 640,
  top: 60,
  width: 10,
  height: 10,
};
const CONDITION_NODE_ID = "condition";
const RECONNECT_NODE_ID = "reconnect-target";
const CONDITION_CASE_RECT = { left: 640, top: 60, width: 10, height: 10 };
const CONDITION_ELSE_RECT = { left: 640, top: 260, width: 10, height: 10 };
const ELSE_POINT = { clientX: 420, clientY: 250 };

const handles: Node<WorkflowNodeData, "workflow">["handles"] = [
  {
    type: "target",
    position: Position.Left,
    x: 0,
    y: 61,
    width: 10,
    height: 10,
  },
  {
    type: "source",
    position: Position.Right,
    x: 238,
    y: 61,
    width: 10,
    height: 10,
  },
];

const nodes: Node<WorkflowNodeData, "workflow">[] = [
  {
    id: ORIGIN_NODE_ID,
    type: "workflow",
    position: { x: 0, y: 0 },
    initialWidth: 248,
    initialHeight: 140,
    handles,
    data: { kind: "agent", title: "Origin", description: "" },
  },
  {
    id: CANDIDATE_NODE_ID,
    type: "workflow",
    position: { x: 400, y: 0 },
    initialWidth: 248,
    initialHeight: 140,
    handles,
    data: { kind: "agent", title: "Candidate", description: "" },
  },
];

/** A condition card renders one output port per case plus ELSE; each must be
 * addressable by handle id so the whole-card drop can name one branch. */
const conditionNodes: Node<WorkflowNodeData, "workflow">[] = [
  nodes[0],
  {
    id: CONDITION_NODE_ID,
    type: "workflow",
    position: { x: 400, y: 0 },
    initialWidth: 248,
    initialHeight: 300,
    handles: [
      handles[0],
      {
        id: "case-1",
        type: "source",
        position: Position.Right,
        x: 238,
        y: 61,
        width: 10,
        height: 10,
      },
      {
        id: "else",
        type: "source",
        position: Position.Right,
        x: 238,
        y: 261,
        width: 10,
        height: 10,
      },
    ],
    data: {
      kind: "condition",
      title: "Condition",
      description: "",
      cases: [
        {
          id: "case-1",
          conditions: [
            {
              variableSelector: ["origin", "status"],
              operator: "equals",
              value: "done",
            },
          ],
        },
      ],
    },
  },
];

const originalElementFromPoint = document.elementFromPoint;
const originalClientWidth = Object.getOwnPropertyDescriptor(
  HTMLElement.prototype,
  "clientWidth",
);
const originalClientHeight = Object.getOwnPropertyDescriptor(
  HTMLElement.prototype,
  "clientHeight",
);

afterEach(() => {
  document.elementFromPoint = originalElementFromPoint;
  if (originalClientWidth === undefined) {
    Reflect.deleteProperty(HTMLElement.prototype, "clientWidth");
  } else {
    Object.defineProperty(
      HTMLElement.prototype,
      "clientWidth",
      originalClientWidth,
    );
  }
  if (originalClientHeight === undefined) {
    Reflect.deleteProperty(HTMLElement.prototype, "clientHeight");
  } else {
    Object.defineProperty(
      HTMLElement.prototype,
      "clientHeight",
      originalClientHeight,
    );
  }
});

beforeEach(async () => {
  await appI18n.changeLanguage("en-US");
  Object.defineProperty(HTMLElement.prototype, "clientWidth", {
    configurable: true,
    get() {
      return 800;
    },
  });
  Object.defineProperty(HTMLElement.prototype, "clientHeight", {
    configurable: true,
    get() {
      return 600;
    },
  });
});

/** jsdom has no layout, and React Flow's document-level gesture needs a window. */
function windowedMouseEvent(
  type: "mousemove" | "mouseup",
  point: { clientX: number; clientY: number } = TITLE_POINT,
): MouseEvent {
  const event = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    button: 0,
    ...point,
  });
  Object.defineProperty(event, "view", { value: window });
  return event;
}

/** Renders the production canvas with only the connection callback observed. */
function renderCanvas(
  onConnect: (connection: Connection) => void,
  graph: { nodes?: typeof nodes; edges?: Edge[] } = {},
  onReconnect: WorkflowCanvasProps["onReconnect"] = vi.fn(),
) {
  const props = {
    capabilities: createMockWorkflowCapabilities("en-US"),
    nodes: graph.nodes ?? nodes,
    annotations: [],
    edges: graph.edges ?? [],
    initialViewport: { x: 0, y: 0, zoom: CANVAS_ZOOM },
    onNodesChange: vi.fn(),
    onEdgesChange: vi.fn(),
    onAddNode: vi.fn(),
    onInsertContainerNode: vi.fn(),
    onToggleIterationCollapsed: vi.fn(),
    onAddAnnotation: vi.fn(),
    onUpdateAnnotation: vi.fn(),
    onOrganize: vi.fn(),
    onConnect,
    onReconnect,
    onBeforeDelete: vi.fn(),
    onDelete: vi.fn(),
    onNodeDragStart: vi.fn(),
    onNodeDragStop: vi.fn(),
    onDeleteAnnotation: vi.fn(),
    canPasteSelection: false,
    onCutSelection: vi.fn(),
    onCopySelection: vi.fn(),
    onPasteSelection: vi.fn(),
    onDuplicateSelection: vi.fn(),
    onAlignSelection: vi.fn(),
    canUndo: false,
    canRedo: false,
    historyPast: [],
    historyFuture: [],
    historyCurrentEvent: null,
    onUndo: vi.fn(),
    onRedo: vi.fn(),
    onHistoryJump: vi.fn(),
    onClearHistory: vi.fn(),
    inspectorCollapsed: true,
    inspectorAvailable: false,
    onExpandInspector: vi.fn(),
    onConfigureGlobalVariables: vi.fn(),
    versionHistory: [],
    previewedVersion: null,
    activeVersion: null,
    onPreviewVersion: vi.fn(),
    onActivateVersion: vi.fn(),
    onPublishDraft: vi.fn(),
    onDeleteVersion: vi.fn(),
    readOnly: false,
  } satisfies WorkflowCanvasProps;

  return render(
    <AppI18nProvider>
      <ReactFlowProvider>
        <WorkflowCanvas {...props} />
      </ReactFlowProvider>
    </AppI18nProvider>,
  );
}

/** The trailing coordinate pair of the preview's cubic bezier path. */
function pathEndpoint(path: SVGPathElement): { x: number; y: number } {
  const match = /(-?[\d.]+),(-?[\d.]+)\s*$/u.exec(path.getAttribute("d") ?? "");
  if (match === null) {
    throw new Error(`unexpected preview path: ${path.getAttribute("d")}`);
  }
  return { x: Number(match[1]), y: Number(match[2]) };
}

describe("WorkflowCanvas whole-card connections", () => {
  it.each([
    {
      originHandle: "source",
      candidateHandle: "target",
      expectedConnection: {
        source: ORIGIN_NODE_ID,
        target: CANDIDATE_NODE_ID,
        sourceHandle: null,
        targetHandle: null,
      },
    },
    {
      originHandle: "target",
      candidateHandle: "source",
      expectedConnection: {
        source: CANDIDATE_NODE_ID,
        target: ORIGIN_NODE_ID,
        sourceHandle: null,
        targetHandle: null,
      },
    },
  ] as const)(
    "snaps a $originHandle drag to the candidate $candidateHandle port and connects on title-bar release",
    async ({ originHandle, candidateHandle, expectedConnection }) => {
      const onConnect = vi.fn();
      const { container } = renderCanvas(onConnect);
      const flow = container.querySelector<HTMLElement>(".react-flow");
      expect(flow).not.toBeNull();
      vi.spyOn(flow as HTMLElement, "getBoundingClientRect").mockReturnValue({
        x: 0,
        y: 0,
        left: 0,
        top: 0,
        right: 800,
        bottom: 600,
        width: 800,
        height: 600,
        toJSON: () => ({}),
      } as DOMRect);
      const originSelector =
        originHandle === "source"
          ? "data-workflow-output"
          : "data-workflow-input";
      const candidateSelector =
        candidateHandle === "source"
          ? "data-workflow-output"
          : "data-workflow-input";
      const originPort = container.querySelector<HTMLElement>(
        `[${originSelector}="${ORIGIN_NODE_ID}"]`,
      );
      expect(originPort).not.toBeNull();
      const candidateCard = container.querySelector<HTMLElement>(
        `[data-workflow-node-id="${CANDIDATE_NODE_ID}"]`,
      );
      const candidateTitle = candidateCard?.querySelector<HTMLElement>("h4");
      const candidatePort = container.querySelector<HTMLElement>(
        `[${candidateSelector}="${CANDIDATE_NODE_ID}"]`,
      );
      expect(candidateCard).not.toBeNull();
      expect(candidateTitle).not.toBeNull();
      expect(candidatePort).not.toBeNull();
      vi.spyOn(
        candidatePort as HTMLElement,
        "getBoundingClientRect",
      ).mockReturnValue({
        ...CANDIDATE_OUTPUT_RECT,
        x: CANDIDATE_OUTPUT_RECT.left,
        y: CANDIDATE_OUTPUT_RECT.top,
        right: CANDIDATE_OUTPUT_RECT.left + CANDIDATE_OUTPUT_RECT.width,
        bottom: CANDIDATE_OUTPUT_RECT.top + CANDIDATE_OUTPUT_RECT.height,
        toJSON: () => ({}),
      } as DOMRect);
      document.elementFromPoint = () => candidateTitle as HTMLElement;

      fireEvent.mouseDown(originPort as HTMLElement, {
        button: 0,
        clientX: 0,
        clientY: 65,
      });
      await act(async () => {
        document.dispatchEvent(windowedMouseEvent("mousemove"));
      });
      await waitFor(() => {
        expect(
          container.querySelector("path.workflow-connection-preview"),
        ).not.toBeNull();
      });
      fireEvent.pointerMove(candidateTitle as HTMLElement, {
        pointerId: 1,
        ...TITLE_POINT,
      });

      await waitFor(() => {
        expect(candidatePort).toHaveClass("workflow-port-candidate");
      });
      const preview = container.querySelector<SVGPathElement>(
        "path.workflow-connection-preview",
      );
      expect(preview).not.toBeNull();
      const endpoint = pathEndpoint(preview as SVGPathElement);
      const expectedPortCenter = {
        x:
          (CANDIDATE_OUTPUT_RECT.left + CANDIDATE_OUTPUT_RECT.width / 2) /
          CANVAS_ZOOM,
        y:
          (CANDIDATE_OUTPUT_RECT.top + CANDIDATE_OUTPUT_RECT.height / 2) /
          CANVAS_ZOOM,
      };
      expect(endpoint.x).toBeCloseTo(expectedPortCenter.x, 2);
      expect(endpoint.y).toBeCloseTo(expectedPortCenter.y, 2);

      await act(async () => {
        document.dispatchEvent(windowedMouseEvent("mouseup"));
      });
      expect(onConnect).toHaveBeenCalledTimes(1);
      expect(onConnect).toHaveBeenCalledWith(expectedConnection);
    },
  );

  it("does not replace React Flow's rejected input-to-input drop with a whole-card connection", async () => {
    const onConnect = vi.fn();
    const { container } = renderCanvas(onConnect);
    const flow = container.querySelector<HTMLElement>(".react-flow");
    expect(flow).not.toBeNull();
    vi.spyOn(flow as HTMLElement, "getBoundingClientRect").mockReturnValue(
      clientRect({ left: 0, top: 0, width: 800, height: 600 }),
    );
    const originInput = container.querySelector<HTMLElement>(
      `[data-workflow-input="${ORIGIN_NODE_ID}"]`,
    );
    const candidateInput = container.querySelector<HTMLElement>(
      `[data-workflow-input="${CANDIDATE_NODE_ID}"]`,
    );
    const candidateOutput = container.querySelector<HTMLElement>(
      `[data-workflow-output="${CANDIDATE_NODE_ID}"]`,
    );
    expect(originInput).not.toBeNull();
    expect(candidateInput).not.toBeNull();
    expect(candidateOutput).not.toBeNull();
    const inputPoint = { clientX: 324, clientY: 53 };
    vi.spyOn(
      candidateInput as HTMLElement,
      "getBoundingClientRect",
    ).mockReturnValue(
      clientRect({ left: 320, top: 48, width: 10, height: 10 }),
    );
    vi.spyOn(
      candidateOutput as HTMLElement,
      "getBoundingClientRect",
    ).mockReturnValue(clientRect(CANDIDATE_OUTPUT_RECT));
    document.elementFromPoint = () => candidateInput as HTMLElement;

    fireEvent.mouseDown(originInput as HTMLElement, {
      button: 0,
      clientX: 0,
      clientY: 65,
    });
    await act(async () => {
      document.dispatchEvent(windowedMouseEvent("mousemove", inputPoint));
    });
    fireEvent.pointerMove(candidateInput as HTMLElement, {
      pointerId: 1,
      ...inputPoint,
    });

    await waitFor(() => {
      expect(
        container.querySelector("path.workflow-connection-preview"),
      ).not.toBeNull();
    });
    // The preview path does not prove that candidate hit testing has run.
    // Queue behind its RAF so an early mouseup cannot hide a stale candidate.
    await act(async () => {
      await new Promise<void>((resolve) => {
        requestAnimationFrame(() => resolve());
      });
    });
    expect(container.querySelector(".workflow-port-candidate")).toBeNull();

    await act(async () => {
      document.dispatchEvent(windowedMouseEvent("mouseup", inputPoint));
    });
    expect(onConnect).not.toHaveBeenCalled();
  });
});

describe("WorkflowCanvas whole-card reconnection", () => {
  it("commits a real edge-anchor drag released on another card's body", async () => {
    const onConnect = vi.fn();
    const onReconnect = vi.fn();
    const reconnectNodes: typeof nodes = [
      ...nodes,
      {
        ...nodes[1],
        id: RECONNECT_NODE_ID,
        position: { x: 800, y: 0 },
        data: {
          kind: "agent",
          title: "Reconnect target",
          description: "",
        },
      },
    ];
    const existingEdge: Edge = {
      id: "existing",
      source: ORIGIN_NODE_ID,
      target: CANDIDATE_NODE_ID,
      sourceHandle: null,
      targetHandle: null,
    };
    const { container } = renderCanvas(
      onConnect,
      { nodes: reconnectNodes, edges: [existingEdge] },
      onReconnect,
    );
    const flow = container.querySelector<HTMLElement>(".react-flow");
    expect(flow).not.toBeNull();
    vi.spyOn(flow as HTMLElement, "getBoundingClientRect").mockReturnValue(
      clientRect({ left: 0, top: 0, width: 800, height: 600 }),
    );
    const reconnectCard = container.querySelector<HTMLElement>(
      `[data-workflow-node-id="${RECONNECT_NODE_ID}"]`,
    );
    const reconnectTitle = reconnectCard?.querySelector<HTMLElement>("h4");
    const reconnectInput = container.querySelector<HTMLElement>(
      `[data-workflow-input="${RECONNECT_NODE_ID}"]`,
    );
    const edgeTarget = container.querySelector<SVGElement>(
      ".react-flow__edgeupdater-target",
    );
    expect(reconnectTitle).not.toBeNull();
    expect(reconnectInput).not.toBeNull();
    expect(edgeTarget).not.toBeNull();
    vi.spyOn(
      reconnectInput as HTMLElement,
      "getBoundingClientRect",
    ).mockReturnValue(
      clientRect({ left: 640, top: 48, width: 10, height: 10 }),
    );
    document.elementFromPoint = () => reconnectTitle as HTMLElement;

    fireEvent.mouseDown(edgeTarget as SVGElement, {
      button: 0,
      clientX: 320,
      clientY: 53,
    });
    await act(async () => {
      document.dispatchEvent(windowedMouseEvent("mousemove"));
    });
    fireEvent.pointerMove(reconnectTitle as HTMLElement, {
      pointerId: 1,
      ...TITLE_POINT,
    });

    await waitFor(() => {
      expect(reconnectInput).toHaveClass("workflow-port-candidate");
    });
    await act(async () => {
      document.dispatchEvent(windowedMouseEvent("mouseup"));
    });

    expect(onConnect).not.toHaveBeenCalled();
    expect(onReconnect).toHaveBeenCalledTimes(1);
    expect(onReconnect).toHaveBeenCalledWith(
      expect.objectContaining({
        id: existingEdge.id,
      }),
      {
        source: ORIGIN_NODE_ID,
        target: RECONNECT_NODE_ID,
        sourceHandle: null,
        targetHandle: null,
      },
    );
  });

  it("does not resubmit a reconnect released on the edge's original card", async () => {
    const onConnect = vi.fn();
    const onReconnect = vi.fn();
    const existingEdge: Edge = {
      id: "existing",
      source: ORIGIN_NODE_ID,
      target: CANDIDATE_NODE_ID,
      sourceHandle: null,
      targetHandle: null,
    };
    const { container } = renderCanvas(
      onConnect,
      { edges: [existingEdge] },
      onReconnect,
    );
    const flow = container.querySelector<HTMLElement>(".react-flow");
    expect(flow).not.toBeNull();
    vi.spyOn(flow as HTMLElement, "getBoundingClientRect").mockReturnValue(
      clientRect({ left: 0, top: 0, width: 800, height: 600 }),
    );
    const originalTitle = container.querySelector<HTMLElement>(
      `[data-workflow-node-id="${CANDIDATE_NODE_ID}"] h4`,
    );
    const originalInput = container.querySelector<HTMLElement>(
      `[data-workflow-input="${CANDIDATE_NODE_ID}"]`,
    );
    const edgeTarget = container.querySelector<SVGElement>(
      ".react-flow__edgeupdater-target",
    );
    expect(originalTitle).not.toBeNull();
    expect(originalInput).not.toBeNull();
    expect(edgeTarget).not.toBeNull();
    vi.spyOn(
      originalInput as HTMLElement,
      "getBoundingClientRect",
    ).mockReturnValue(
      clientRect({ left: 640, top: 48, width: 10, height: 10 }),
    );
    document.elementFromPoint = () => originalTitle as HTMLElement;

    fireEvent.mouseDown(edgeTarget as SVGElement, {
      button: 0,
      clientX: 320,
      clientY: 53,
    });
    await act(async () => {
      document.dispatchEvent(windowedMouseEvent("mousemove"));
    });
    fireEvent.pointerMove(originalTitle as HTMLElement, {
      pointerId: 1,
      ...TITLE_POINT,
    });

    // The original card is still a highlighted drop target; only the commit is skipped.
    await waitFor(() => {
      expect(originalInput).toHaveClass("workflow-port-candidate");
    });
    await act(async () => {
      document.dispatchEvent(windowedMouseEvent("mouseup"));
    });

    expect(onConnect).not.toHaveBeenCalled();
    expect(onReconnect).not.toHaveBeenCalled();
  });
});

/** A jsdom layout box for a port; React Flow measures handles from the DOM. */
function clientRect(rect: {
  left: number;
  top: number;
  width: number;
  height: number;
}): DOMRect {
  return {
    ...rect,
    x: rect.left,
    y: rect.top,
    right: rect.left + rect.width,
    bottom: rect.top + rect.height,
    toJSON: () => ({}),
  } as DOMRect;
}

/** The client-space center of a port, converted into the canvas's flow space. */
function portCenterInFlow(rect: typeof CANDIDATE_OUTPUT_RECT): {
  x: number;
  y: number;
} {
  return {
    x: (rect.left + rect.width / 2) / CANVAS_ZOOM,
    y: (rect.top + rect.height / 2) / CANVAS_ZOOM,
  };
}

/** Presses the origin input port and moves over the condition card's body. */
async function dragFromOriginInputTo(
  container: HTMLElement,
  point: { clientX: number; clientY: number },
) {
  const originPort = container.querySelector<HTMLElement>(
    `[data-workflow-input="${ORIGIN_NODE_ID}"]`,
  );
  expect(originPort).not.toBeNull();
  fireEvent.mouseDown(originPort as HTMLElement, {
    button: 0,
    clientX: 0,
    clientY: 65,
  });
  await act(async () => {
    document.dispatchEvent(windowedMouseEvent("mousemove", point));
  });
  await waitFor(() => {
    expect(
      container.querySelector("path.workflow-connection-preview"),
    ).not.toBeNull();
  });
  const card = container.querySelector<HTMLElement>(
    `[data-workflow-node-id="${CONDITION_NODE_ID}"]`,
  );
  expect(card).not.toBeNull();
  fireEvent.pointerMove(card as HTMLElement, { pointerId: 1, ...point });
}

describe("WorkflowCanvas whole-card connections onto a condition card", () => {
  function renderConditionCanvas(
    onConnect: (connection: Connection) => void,
    edges: Edge[] = [],
  ) {
    const result = renderCanvas(
      onConnect,
      edges.length === 0
        ? { nodes: conditionNodes }
        : { nodes: conditionNodes, edges },
    );
    const { container } = result;
    const flow = container.querySelector<HTMLElement>(".react-flow");
    expect(flow).not.toBeNull();
    vi.spyOn(flow as HTMLElement, "getBoundingClientRect").mockReturnValue(
      clientRect({ left: 0, top: 0, width: 800, height: 600 }),
    );
    const casePort = container.querySelector<HTMLElement>(
      `[data-workflow-output="${CONDITION_NODE_ID}"][data-handleid="case-1"]`,
    );
    const elsePort = container.querySelector<HTMLElement>(
      `[data-workflow-output="${CONDITION_NODE_ID}"][data-handleid="else"]`,
    );
    expect(casePort).not.toBeNull();
    expect(elsePort).not.toBeNull();
    vi.spyOn(casePort as HTMLElement, "getBoundingClientRect").mockReturnValue(
      clientRect(CONDITION_CASE_RECT),
    );
    vi.spyOn(elsePort as HTMLElement, "getBoundingClientRect").mockReturnValue(
      clientRect(CONDITION_ELSE_RECT),
    );
    document.elementFromPoint = () =>
      container.querySelector<HTMLElement>(
        `[data-workflow-node-id="${CONDITION_NODE_ID}"]`,
      ) as HTMLElement;
    return { ...result, casePort, elsePort };
  }

  it.each([
    {
      point: TITLE_POINT,
      highlighted: "case-1",
      portRect: CONDITION_CASE_RECT,
    },
    {
      point: ELSE_POINT,
      highlighted: "else",
      portRect: CONDITION_ELSE_RECT,
    },
  ] as const)(
    "reverse drag released at ($point.clientX, $point.clientY) highlights, previews and commits only the $highlighted branch",
    async ({ point, highlighted, portRect }) => {
      const onConnect = vi.fn();
      const { container, casePort, elsePort } =
        renderConditionCanvas(onConnect);
      await dragFromOriginInputTo(container, point);

      const highlightedPort = highlighted === "case-1" ? casePort : elsePort;
      const otherPort = highlighted === "case-1" ? elsePort : casePort;
      await waitFor(() => {
        expect(highlightedPort).toHaveClass("workflow-port-candidate");
      });
      expect(otherPort).not.toHaveClass("workflow-port-candidate");
      const preview = container.querySelector<SVGPathElement>(
        "path.workflow-connection-preview",
      );
      expect(preview).not.toBeNull();
      const endpoint = pathEndpoint(preview as SVGPathElement);
      const expected = portCenterInFlow(portRect);
      expect(endpoint.x).toBeCloseTo(expected.x, 2);
      expect(endpoint.y).toBeCloseTo(expected.y, 2);

      await act(async () => {
        document.dispatchEvent(windowedMouseEvent("mouseup", point));
      });
      expect(onConnect).toHaveBeenCalledTimes(1);
      expect(onConnect).toHaveBeenCalledWith({
        source: CONDITION_NODE_ID,
        target: ORIGIN_NODE_ID,
        sourceHandle: highlighted,
        targetHandle: null,
      });
    },
  );

  it("does not connect a reverse drag that would duplicate an existing edge", async () => {
    const onConnect = vi.fn();
    const { container, casePort, elsePort } = renderConditionCanvas(onConnect, [
      {
        id: "existing",
        source: CONDITION_NODE_ID,
        target: ORIGIN_NODE_ID,
        sourceHandle: "case-1",
        targetHandle: null,
      },
    ]);
    await dragFromOriginInputTo(container, TITLE_POINT);

    // The release-time validation is the last guard after the hover feedback.
    await act(async () => {
      document.dispatchEvent(windowedMouseEvent("mouseup"));
    });
    expect(casePort).not.toHaveClass("workflow-port-candidate");
    expect(elsePort).not.toHaveClass("workflow-port-candidate");
    expect(onConnect).not.toHaveBeenCalled();
  });
});

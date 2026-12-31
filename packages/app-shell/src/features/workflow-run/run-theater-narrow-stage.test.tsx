import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import type { GraphWorkflowRun, HitlRequest } from "@ora/workflow-runtime";
import { appI18n } from "../../i18n/i18n-instance";
import { useRunNodeFocusStore } from "../../state/stores/run-node-focus-store";
import { responsiveReviewWidth } from "../../state/stores/review-layout";
import { createTestClient } from "../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createAgentMemory, agentHandlers } from "../../test/memory/agents";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import { RunTheater } from "./run-theater";
import {
  MIN_INSPECTOR_WIDTH,
  fitInspectorWidth,
} from "./run-theater-inspector-layout";

const NARROW_HINT =
  "窗口较窄，节点详情让位以保留舞台；请加宽窗口或收起文件/变更面板";
const DEFAULT_HINT = "点击卡片右上角按钮查看阶段详情";

/** Test double that reports the stage column width the browser layout would produce. */
class ManualResizeObserver implements ResizeObserver {
  static instances: ManualResizeObserver[] = [];
  private readonly targets = new Set<Element>();

  constructor(private readonly callback: ResizeObserverCallback) {
    ManualResizeObserver.instances.push(this);
  }

  observe(target: Element): void {
    this.targets.add(target);
  }

  unobserve(target: Element): void {
    this.targets.delete(target);
  }

  disconnect(): void {
    this.targets.clear();
  }

  observes(target: Element): boolean {
    return this.targets.has(target);
  }

  emit(target: Element, width: number, height = 0): void {
    if (!this.targets.has(target)) {
      return;
    }
    this.callback(
      [
        {
          target,
          contentRect: { width, height } as DOMRectReadOnly,
        } as ResizeObserverEntry,
      ],
      this,
    );
  }
}

const originalResizeObserver = globalThis.ResizeObserver;

function openHitlRequest(): HitlRequest {
  return {
    id: "hitl-writer",
    runId: "run-narrow",
    nodeId: "writer",
    schema: {
      kind: "clarify",
      title: "Clarify",
      fields: [
        { name: "answer", type: "text", label: "Answer", required: true },
      ],
    },
    blocking: true,
    policy: "wait",
    status: "open",
    createdAt: "2026-09-28T10:00:00+08:00",
  };
}

function fixture({ hitl = false }: { hitl?: boolean } = {}): GraphWorkflowRun {
  const now = "2026-09-28T10:00:00+08:00";
  return {
    id: "run-narrow",
    projectId: "project",
    definitionId: "definition",
    name: "Narrow theater",
    status: hitl ? "awaiting_input" : "running",
    createdAt: now,
    updatedAt: now,
    openHitls: hitl ? [openHitlRequest()] : [],
    definitionSnapshot: {
      id: "definition",
      name: "Narrow theater",
      description: "",
      updatedAt: now,
      viewport: { x: 0, y: 0, zoom: 1 },
      nodes: [
        {
          id: "start",
          type: "workflow",
          position: { x: 0, y: 0 },
          data: { kind: "start", title: "Start", description: "" },
        },
        {
          id: "writer",
          type: "workflow",
          position: { x: 320, y: 0 },
          data: {
            kind: "agent",
            title: "Writer",
            description: "Writes the run summary",
            instruction: "Draft the summary",
          },
        },
      ],
      edges: [{ id: "start-writer", source: "start", target: "writer" }],
    },
    nodeStates: {
      start: { status: "succeeded" },
      writer: hitl
        ? { status: "awaiting_input" }
        : { status: "succeeded", output: { summary: "draft" } },
    },
  };
}

function mountTheater({
  reviewPanelOpen = false,
  hitl = false,
  run = fixture({ hitl }),
}: { reviewPanelOpen?: boolean; hitl?: boolean; run?: GraphWorkflowRun } = {}) {
  const state = { ...createPluginMemory(), ...createAgentMemory() };
  const client = createTestClient({
    ...pluginHandlers(state),
    ...agentHandlers(state),
  });
  const chat = createChatStore(client.session);
  const theater = (sessionConversationNodeId: string | null) => (
    <RunTheater
      sessionConversationNodeId={sessionConversationNodeId}
      run={run}
      focusNodeId="writer"
      onFocusNode={vi.fn()}
      artifacts={[]}
      conversationByNodeId={new Map()}
      revealedArtifactId={null}
      reviewPanelOpen={reviewPanelOpen}
      onShowOverview={vi.fn()}
    />
  );
  const view = render(theater(null), {
    wrapper: createHookWrapper(client, createTestQueryClient(), chat),
  });
  return (id: string | null) => view.rerender(theater(id));
}

function stageElement(): HTMLElement {
  const stage = document.querySelector<HTMLElement>(
    '[data-slot="theater-stage"]',
  );
  if (stage === null) {
    throw new Error("theater stage is missing");
  }
  return stage;
}

function stageContent(): HTMLElement {
  const content = document.querySelector<HTMLElement>(
    '[data-slot="theater-stage-content"]',
  );
  if (content === null) {
    throw new Error("theater stage content is missing");
  }
  return content;
}

function inspectorRail(): HTMLElement {
  const rail = document.querySelector<HTMLElement>(
    '[data-slot="theater-inspector"]',
  );
  if (rail === null) {
    throw new Error("theater inspector rail is missing");
  }
  return rail;
}

/** Drives the inspector width animation frame by frame without a real clock. */
function installFramePump() {
  let now = 0;
  let nextId = 1;
  const pending = new Map<number, FrameRequestCallback>();
  vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
    const id = nextId++;
    pending.set(id, callback);
    return id;
  });
  vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
    pending.delete(id);
  });
  vi.spyOn(window.performance, "now").mockImplementation(() => now);
  return {
    advance(ms: number): void {
      now += ms;
      const callbacks = [...pending.values()];
      pending.clear();
      act(() => {
        for (const callback of callbacks) {
          callback(now);
        }
      });
    },
  };
}

/** Turns the global reduced-motion shim off so width settle animates. */
function enableMotion(): void {
  const mocked = vi.mocked(window.matchMedia);
  const previous = mocked.getMockImplementation();
  mocked.mockImplementation(
    (query) =>
      ({
        ...previous?.(query),
        matches: false,
      }) as MediaQueryList,
  );
}

function setStageWidth(width: number): void {
  const stage = stageElement();
  const observer = ManualResizeObserver.instances.find((instance) =>
    instance.observes(stage),
  );
  if (observer === undefined) {
    throw new Error("theater stage is not observed");
  }
  act(() => observer.emit(stage, width));
}

beforeEach(async () => {
  await appI18n.changeLanguage("zh-CN");
  useRunNodeFocusStore.setState({ request: null, staged: null });
  ManualResizeObserver.instances = [];
  globalThis.ResizeObserver =
    ManualResizeObserver as unknown as typeof ResizeObserver;
  const matchMedia = window.matchMedia.bind(window);
  vi.spyOn(window, "matchMedia").mockImplementation((query) => ({
    ...matchMedia(query),
    matches:
      query === "(prefers-reduced-motion: reduce)" || matchMedia(query).matches,
  }));
});

afterEach(() => {
  vi.restoreAllMocks();
  globalThis.ResizeObserver = originalResizeObserver;
});

describe("fitInspectorWidth", () => {
  it("passes the preferred width through when the host is unmeasured", () => {
    expect(fitInspectorWidth(320, 0)).toBe(320);
  });

  it("keeps the preferred width while the stage floor leaves room for it", () => {
    expect(fitInspectorWidth(320, 720)).toBe(320);
  });

  it("clamps the rail to the room above the stage floor", () => {
    expect(fitInspectorWidth(320, 660)).toBe(292);
  });

  it("yields once even the minimum inspector width cannot fit", () => {
    expect(fitInspectorWidth(MIN_INSPECTOR_WIDTH, 608)).toBe(240);
    expect(fitInspectorWidth(MIN_INSPECTOR_WIDTH, 607)).toBe(0);
    expect(fitInspectorWidth(320, 440)).toBe(0);
  });
});

describe("RunTheater narrow stage inspector", () => {
  it("opens a parallel agent session without a transparent first frame", () => {
    enableMotion();
    const run = fixture();
    run.definitionSnapshot.nodes.push({
      id: "reviewer",
      type: "workflow",
      position: { x: 320, y: 240 },
      data: { kind: "agent", title: "Reviewer", description: "" },
    });
    run.definitionSnapshot.edges.push({
      id: "start-reviewer",
      source: "start",
      target: "reviewer",
    });
    run.nodeStates.writer = { status: "running" };
    run.nodeStates.reviewer = { status: "running" };
    const showSession = mountTheater({ run });
    const carousel = () =>
      screen.queryByRole("group", { name: "切换并行节点" });
    expect(carousel()).toBeInTheDocument();

    showSession("writer");
    expect(carousel()).not.toBeInTheDocument();
    const frame = stageContent().querySelector("article")!.parentElement!;
    expect(frame).toHaveClass("flex-1");
    expect(frame).not.toHaveClass("fade-in");

    showSession(null);
    expect(carousel()).toBeInTheDocument();
  });

  it("fills the stage without tweening the mounted card from zero height", () => {
    enableMotion();
    const showSession = mountTheater();
    const frame = stageContent().querySelector("article")!.parentElement!;
    expect(frame).toHaveClass("animate-in", "fade-in");
    expect(frame).not.toHaveClass("flex-1");

    showSession("writer");
    expect(stageContent().querySelector("article")!.parentElement).toBe(frame);
    expect(frame).toHaveClass("flex-1", "transition-none");
    const session = screen.getByText(
      appI18n.t("workflowRun.conversation.idle"),
    ).parentElement!;
    expect(session).not.toHaveClass("animate-in");
    expect(session).not.toHaveClass("duration-200");

    showSession(null);
    expect(frame).not.toHaveClass("flex-1");
    expect(screen.getByText("Draft the summary")).toBeVisible();
  });

  it("keeps the instruction layout stable across folding and rewrapping", async () => {
    const user = userEvent.setup();
    mountTheater();
    const content = screen
      .getByText("Draft the summary")
      .closest(".flow-root")!;
    const observer = ManualResizeObserver.instances.find((item) =>
      item.observes(content),
    )!;
    // jsdom has no line layout. Deliver the natural four/five-line sizes.
    (content as HTMLElement).style.lineHeight = "24px";
    const measure = (width: number, height: number) =>
      act(() => observer.emit(content, width, height));
    const header = screen.getByRole("button", { name: "复制指令" })
      .parentElement!.parentElement!;
    expect(stageContent()).toHaveClass("[scrollbar-gutter:stable]");
    expect(header).toHaveClass("min-h-7");
    measure(340, 96);
    expect(screen.queryByRole("button", { name: "展开指令" })).toBeNull();
    measure(320, 120);
    const toggle = screen.getByRole("button", { name: "展开指令" });
    await user.click(toggle);
    measure(319.5, 120);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    await user.click(toggle);
    measure(320, 120);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(header).toHaveClass("min-h-7");
    measure(340, 96);
    expect(toggle).not.toBeInTheDocument();
    measure(320, 120);
    expect(screen.getByRole("button", { name: "展开指令" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
  });

  it("yields the inspector when the 900px dual-panel layout leaves 440px for the stage", async () => {
    const user = userEvent.setup();
    const reviewWidth = responsiveReviewWidth(900);
    expect(reviewWidth).toBe(460);
    mountTheater({ reviewPanelOpen: true });
    setStageWidth(900 - reviewWidth);

    await user.click(screen.getByRole("button", { name: "打开节点详情" }));

    expect(
      screen.queryByRole("complementary", { name: "阶段详情" }),
    ).not.toBeInTheDocument();
    expect(inspectorRail()).toHaveAttribute("aria-hidden", "true");
    expect(inspectorRail().style.width).toBe("0px");
    expect(stageContent().style.right).toBe("0px");
    expect(screen.getByRole("article", { name: /Writer/ })).toBeInTheDocument();
    expect(screen.getByText(NARROW_HINT)).toBeInTheDocument();
    expect(screen.queryByText(DEFAULT_HINT)).not.toBeInTheDocument();
  });

  it("keeps the default inspector width when only the inspector shares a 900px stage", async () => {
    const user = userEvent.setup();
    mountTheater();
    setStageWidth(900);

    await user.click(screen.getByRole("button", { name: "打开节点详情" }));

    expect(
      screen.getByRole("complementary", { name: "阶段详情" }),
    ).toBeInTheDocument();
    expect(inspectorRail().style.width).toBe("320px");
    expect(stageContent().style.right).toBe("320px");
    expect(screen.getByText("按 Esc 返回全图")).toBeInTheDocument();
  });

  it("keeps both panels open at wide dual-panel widths", async () => {
    const user = userEvent.setup();
    const reviewWidth = responsiveReviewWidth(1200);
    expect(reviewWidth).toBe(480);
    mountTheater({ reviewPanelOpen: true });
    setStageWidth(1200 - reviewWidth);

    await user.click(screen.getByRole("button", { name: "打开节点详情" }));

    expect(
      screen.getByRole("complementary", { name: "阶段详情" }),
    ).toBeInTheDocument();
    expect(inspectorRail().style.width).toBe("320px");
    expect(stageContent().style.right).toBe("320px");
  });

  it("clamps to the remaining room, yields when narrowed, and restores the preferred width on reopen", async () => {
    const user = userEvent.setup();
    mountTheater();
    setStageWidth(660);

    await user.click(screen.getByRole("button", { name: "打开节点详情" }));
    expect(inspectorRail().style.width).toBe("292px");
    expect(stageContent().style.right).toBe("292px");

    // Growing again lets the rail reclaim its preferred width.
    setStageWidth(900);
    expect(inspectorRail().style.width).toBe("320px");
    expect(stageContent().style.right).toBe("320px");

    // Opening the review panel drops the shared column to 440px: the rail yields.
    setStageWidth(440);
    expect(inspectorRail()).toHaveAttribute("aria-hidden", "true");
    expect(inspectorRail().style.width).toBe("0px");
    expect(stageContent().style.right).toBe("0px");
    expect(screen.getByText(NARROW_HINT)).toBeInTheDocument();

    // Widening does not reopen behind the user's back; the toggle does.
    setStageWidth(900);
    expect(inspectorRail().style.width).toBe("0px");
    await user.click(screen.getByRole("button", { name: "打开节点详情" }));
    expect(inspectorRail().style.width).toBe("320px");
    expect(stageContent().style.right).toBe("320px");
  });

  it("keeps an expanded HITL form when the stage has no room for the inspector", async () => {
    const user = userEvent.setup();
    const reviewWidth = responsiveReviewWidth(900);
    mountTheater({ reviewPanelOpen: true, hitl: true });
    setStageWidth(900 - reviewWidth);

    // The focused act owns an open gate, so the composer starts expanded.
    expect(document.querySelector("[data-hitl-collapse]")).not.toBeNull();

    await user.click(screen.getByRole("button", { name: "打开节点详情" }));

    expect(inspectorRail()).toHaveAttribute("aria-hidden", "true");
    expect(inspectorRail().style.width).toBe("0px");
    expect(document.querySelector("[data-hitl-collapse]")).not.toBeNull();
  });

  it("stays closed when the stage widens during the closing animation", async () => {
    enableMotion();
    const frames = installFramePump();
    const user = userEvent.setup();
    mountTheater();
    setStageWidth(900);

    await user.click(screen.getByRole("button", { name: "打开节点详情" }));
    // 0 → 320 over 180ms: a zero-progress frame, a partial frame, then settle.
    frames.advance(0);
    frames.advance(90);
    frames.advance(90);
    expect(inspectorRail().style.width).toBe("320px");

    await user.click(screen.getByRole("button", { name: "关闭阶段详情" }));
    frames.advance(60);
    // Still mid-close: the rail is visibly narrowing but the user closed it.
    expect(Number.parseFloat(inspectorRail().style.width)).toBeGreaterThan(1);

    setStageWidth(1270);
    frames.advance(60);
    frames.advance(60);

    expect(inspectorRail().style.width).toBe("0px");
    expect(inspectorRail()).toHaveAttribute("aria-hidden", "true");
    expect(stageContent().style.right).toBe("0px");
  });

  it("stays closed after dragging the rail to zero and then widening the stage", async () => {
    const user = userEvent.setup();
    mountTheater({ reviewPanelOpen: true });
    // A 1270px window with Files open leaves the stage room for the 320px rail.
    setStageWidth(698);

    await user.click(screen.getByRole("button", { name: "打开节点详情" }));
    expect(inspectorRail().style.width).toBe("320px");

    // Drag the separator right until the rail has no visible width left.
    const separator = screen.getByRole("separator");
    separator.setPointerCapture = vi.fn();
    separator.hasPointerCapture = vi.fn(() => false);
    separator.releasePointerCapture = vi.fn();
    fireEvent.pointerDown(separator, {
      pointerId: 1,
      button: 0,
      clientX: 500,
    });
    fireEvent.pointerMove(separator, { pointerId: 1, clientX: 820 });
    fireEvent.pointerUp(separator, { pointerId: 1, clientX: 820 });
    expect(inspectorRail().style.width).toBe("0px");
    expect(inspectorRail()).toHaveAttribute("aria-hidden", "true");

    // Widening the window (1320px) must not reopen the rail behind the user.
    setStageWidth(726);
    expect(inspectorRail().style.width).toBe("0px");
    expect(inspectorRail()).toHaveAttribute("aria-hidden", "true");
    expect(stageContent().style.right).toBe("0px");

    // The first click after the drag opens the rail again instead of closing.
    await user.click(screen.getByRole("button", { name: "打开节点详情" }));
    expect(inspectorRail().style.width).toBe("320px");
    expect(stageContent().style.right).toBe("320px");
  });
});

import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import type { GraphWorkflowRun } from "@ora/workflow-runtime";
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

  emit(target: Element, width: number): void {
    if (!this.targets.has(target)) {
      return;
    }
    this.callback(
      [
        {
          target,
          contentRect: { width } as DOMRectReadOnly,
        } as ResizeObserverEntry,
      ],
      this,
    );
  }
}

const originalResizeObserver = globalThis.ResizeObserver;

function fixture(): GraphWorkflowRun {
  const now = "2026-09-28T10:00:00+08:00";
  return {
    id: "run-narrow",
    projectId: "project",
    definitionId: "definition",
    name: "Narrow theater",
    status: "running",
    createdAt: now,
    updatedAt: now,
    openHitls: [],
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
      writer: { status: "succeeded", output: { summary: "draft" } },
    },
  };
}

function mountTheater({
  reviewPanelOpen = false,
}: { reviewPanelOpen?: boolean } = {}) {
  const state = { ...createPluginMemory(), ...createAgentMemory() };
  const client = createTestClient({
    ...pluginHandlers(state),
    ...agentHandlers(state),
  });
  const chat = createChatStore(client.session);
  return render(
    <RunTheater
      run={fixture()}
      focusNodeId="writer"
      onFocusNode={vi.fn()}
      artifacts={[]}
      conversationByNodeId={new Map()}
      revealedArtifactId={null}
      reviewPanelOpen={reviewPanelOpen}
      onShowOverview={vi.fn()}
    />,
    { wrapper: createHookWrapper(client, createTestQueryClient(), chat) },
  );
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
});

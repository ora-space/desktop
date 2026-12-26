import { act, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import type { WorkflowNodeData } from "@ora/workflow-runtime";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createTestClient } from "../../test/contracts-transport";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import { createAgentMemory, agentHandlers } from "../../test/memory/agents";
import { appI18n } from "../../i18n/i18n-instance";
import { RunTheaterParallelStage } from "./run-theater-parallel-stage";

/** Test double that reports the card heights the layout would produce in a browser. */
class ManualResizeObserver implements ResizeObserver {
  static instances: ManualResizeObserver[] = [];
  private readonly observed = new Set<Element>();

  constructor(private readonly callback: ResizeObserverCallback) {
    ManualResizeObserver.instances.push(this);
  }

  observe(target: Element): void {
    this.observed.add(target);
  }

  unobserve(target: Element): void {
    this.observed.delete(target);
  }

  disconnect(): void {
    this.observed.clear();
  }

  observedActIds(): string[] {
    return [...this.observed].flatMap((target) => {
      const nodeId =
        target instanceof HTMLElement
          ? target.dataset.parallelActId
          : undefined;
      return nodeId === undefined ? [] : [nodeId];
    });
  }

  emit(heights: ReadonlyMap<string, number>): void {
    const entries: ResizeObserverEntry[] = [];
    for (const target of this.observed) {
      const nodeId =
        target instanceof HTMLElement
          ? target.dataset.parallelActId
          : undefined;
      const height = nodeId === undefined ? undefined : heights.get(nodeId);
      if (height === undefined) {
        continue;
      }
      entries.push({
        target,
        contentRect: { height } as DOMRectReadOnly,
      } as ResizeObserverEntry);
    }
    if (entries.length > 0) {
      this.callback(entries, this);
    }
  }
}

const originalResizeObserver = globalThis.ResizeObserver;

function createWrapper() {
  const state = { ...createPluginMemory(), ...createAgentMemory() };
  const client = createTestClient({
    ...pluginHandlers(state),
    ...agentHandlers(state),
  });
  return createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );
}

function parallelAct(nodeId: string, title: string, instruction: string) {
  const data: WorkflowNodeData = {
    kind: "agent",
    title,
    description: `${title}说明`,
    instruction,
  };
  return {
    nodeId,
    data,
    state: { status: "succeeded" as const },
    artifactCount: 0,
    conversation: [],
  };
}

const ACTS = [
  parallelAct("short", "短卡", "一句话指令"),
  parallelAct("long", "长卡", "多屏长指令\n".repeat(120)),
];

function StageHarness() {
  const [primaryId, setPrimaryId] = useState("short");
  return (
    <RunTheaterParallelStage
      runId="run-parallel"
      acts={ACTS}
      primaryId={primaryId}
      onFocusNode={setPrimaryId}
      inspectorOpen={false}
      onToggleInspector={vi.fn()}
    />
  );
}

function stageObserver(): ManualResizeObserver {
  const observer = ManualResizeObserver.instances.find(
    (instance) =>
      instance.observedActIds().includes("short") &&
      instance.observedActIds().includes("long"),
  );
  if (observer === undefined) {
    throw new Error("parallel stage did not observe its act cards");
  }
  return observer;
}

function renderStage() {
  render(<StageHarness />, { wrapper: createWrapper() });
  const viewport = screen.getByRole("group", { name: "切换并行节点" });
  const observer = stageObserver();
  act(() =>
    observer.emit(
      new Map([
        ["short", 180],
        ["long", 1400],
      ]),
    ),
  );
  return { viewport, observer };
}

beforeEach(async () => {
  await appI18n.changeLanguage("zh-CN");
  ManualResizeObserver.instances = [];
  globalThis.ResizeObserver =
    ManualResizeObserver as unknown as typeof ResizeObserver;
});

afterEach(() => {
  globalThis.ResizeObserver = originalResizeObserver;
});

describe("RunTheaterParallelStage viewport height", () => {
  it("follows the focused card instead of the tallest peer", () => {
    const { viewport } = renderStage();
    expect(viewport).toHaveClass("overflow-hidden");
    expect(viewport.style.height).toBe("180px");
    expect(viewport.className).toContain("transition-[height]");
    expect(viewport.className).toContain("motion-reduce:transition-none");
    // Cards keep their own natural height instead of stretching to the row.
    expect(viewport.querySelector(".items-start")).not.toBeNull();
  });

  it("anchors the switch buttons near the card top instead of the track middle", () => {
    renderStage();
    for (const name of ["上一个并行节点", "下一个并行节点"]) {
      const button = screen.getByRole("button", { name });
      expect(button).toHaveClass("top-8");
      expect(button.className).not.toContain("top-1/2");
      expect(button.className).not.toContain("-translate-y-1/2");
    }
  });

  it("moves the viewport height to the incoming card when switching", async () => {
    vi.useFakeTimers();
    try {
      const { viewport } = renderStage();
      expect(viewport.style.height).toBe("180px");

      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "聚焦到 长卡" }));
        await vi.advanceTimersByTimeAsync(600);
      });
      expect(viewport.style.height).toBe("1400px");

      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "聚焦到 短卡" }));
        await vi.advanceTimersByTimeAsync(600);
      });
      expect(viewport.style.height).toBe("180px");
    } finally {
      vi.useRealTimers();
    }
  });

  it("interpolates height toward the peer revealed by a drag and settles on it", async () => {
    vi.useFakeTimers();
    try {
      const { viewport } = renderStage();
      viewport.setPointerCapture = vi.fn();
      viewport.hasPointerCapture = vi.fn(() => false);
      const title = screen.getByText("短卡", { selector: "h4" });

      fireEvent.pointerDown(title, { pointerId: 1, button: 0, clientX: 300 });
      fireEvent.pointerMove(viewport, { pointerId: 1, clientX: 230 });
      // Halfway toward the 1400px card: 180 + (1400 - 180) / 2.
      expect(viewport.style.height).toBe("790px");
      // The height tween is off while the pointer drives it frame by frame.
      expect(viewport.className).not.toContain("transition-[height]");

      await act(async () => {
        fireEvent.pointerUp(viewport, { pointerId: 1, clientX: 230 });
        await vi.advanceTimersByTimeAsync(600);
      });
      expect(viewport.style.height).toBe("1400px");
    } finally {
      vi.useRealTimers();
    }
  });
});

import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { createChatStore } from "@ora/chat";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createTestClient } from "../../test/contracts-transport";
import { createPluginMemory, pluginHandlers } from "../../test/memory/plugins";
import { createAgentMemory, agentHandlers } from "../../test/memory/agents";
import { appI18n } from "../../i18n/i18n-instance";
import { RunTheaterParallelStage } from "./run-theater-parallel-stage";

function renderStage(onFocusNode: (nodeId: string) => void) {
  const state = { ...createPluginMemory(), ...createAgentMemory() };
  const client = createTestClient({
    ...pluginHandlers(state),
    ...agentHandlers(state),
  });
  return render(
    <RunTheaterParallelStage
      runId="run-parallel"
      acts={["a", "b"].map((id) => ({
        nodeId: id,
        data: {
          kind: "agent" as const,
          title: `act ${id}`,
          description: `description ${id}`,
          instruction: `instruction ${id}`,
        },
        state: { status: "succeeded" as const },
        artifactCount: 0,
        conversation: [],
      }))}
      primaryId="a"
      onFocusNode={onFocusNode}
      inspectorOpen={false}
      onToggleInspector={vi.fn()}
    />,
    {
      wrapper: createHookWrapper(
        client,
        createTestQueryClient(),
        createChatStore(client.session),
      ),
    },
  );
}

function drag(target: Element) {
  const track = screen.getByRole("group", { name: "切换并行节点" });
  track.setPointerCapture = vi.fn();
  track.hasPointerCapture = vi.fn(() => false);
  fireEvent.pointerDown(target, { pointerId: 1, button: 0, clientX: 300 });
  fireEvent.pointerMove(track, { pointerId: 1, clientX: 100 });
  fireEvent.pointerUp(track, { pointerId: 1, clientX: 100 });
  return track.setPointerCapture;
}

beforeEach(async () => {
  await appI18n.changeLanguage("zh-CN");
});

it("leaves pointer and arrow keys on run text to text selection", () => {
  const onFocusNode = vi.fn();
  renderStage(onFocusNode);
  const text = screen.getByText("instruction a");
  expect(drag(text)).not.toHaveBeenCalled();
  fireEvent.keyDown(text, { key: "ArrowRight" });
  expect(onFocusNode).not.toHaveBeenCalled();
});

it("still starts drag-to-switch from the rest of the card", () => {
  renderStage(vi.fn());
  expect(
    drag(screen.getByText("act a", { selector: "h4" })),
  ).toHaveBeenCalled();
});

it("keeps the hidden peer card out of the focus order", async () => {
  renderStage(vi.fn());
  const hidden = screen
    .getByText("instruction b")
    .closest("[aria-hidden='true']");
  expect(hidden).toHaveAttribute("inert");
  const visible = screen
    .getByText("instruction a")
    .closest("[aria-hidden='false']");
  expect(visible).not.toHaveAttribute("inert");
});

import { act, renderHook } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { ChatTurn } from "@ora/chat";
import { useArtifactIndices } from "./use-artifact-indices";

function history(path: string): ChatTurn[] {
  return [
    {
      id: "same-turn",
      userMessage: {
        id: "prompt",
        role: "user",
        kind: "message",
        content: "read",
        createdAt: 1,
      },
      items: Array.from({ length: 20 }, (_, index) => ({
        id: String(index),
        kind: "toolCall" as const,
        title: "Read",
        toolKind: "read" as const,
        status: "completed" as const,
        createdAt: 1,
        updatedAt: 2,
        locations: [],
        content: [
          {
            type: "content" as const,
            content: { type: "text" as const, text: path },
          },
        ],
      })),
      status: "completed",
      stopReason: null,
      error: null,
      createdAt: 1,
    },
  ];
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

it("slices embedded history, cancels stale work and reuses only unchanged tool objects", () => {
  vi.useFakeTimers();
  let now = 0;
  vi.spyOn(performance, "now").mockImplementation(() => (now += 5));
  const first = history("src/a.ts");
  const second = history("src/b.ts");
  const { result, rerender, unmount } = renderHook(
    (turns: ChatTurn[]) => useArtifactIndices(turns, true, true),
    { initialProps: first },
  );
  expect(result.current).toBeUndefined();
  act(() => vi.advanceTimersToNextFrame());
  expect(result.current).toBeUndefined();
  rerender(second);
  act(() => vi.runAllTimers());
  expect(result.current?.[0].referenced).toEqual(["src/b.ts"]);
  rerender(first);
  expect(result.current).toBeUndefined();
  unmount();
  expect(vi.getTimerCount()).toBe(0);
  const reopened = renderHook(() => useArtifactIndices(second, true, true));
  expect(reopened.result.current?.[0].referenced).toEqual(["src/b.ts"]);
});

it("skips unbound workspaces and keeps ordinary chat links synchronous", () => {
  const turns = history("src/c.ts");
  const { result, rerender } = renderHook(
    (enabled: boolean) => useArtifactIndices(turns, enabled, false),
    { initialProps: false },
  );
  expect(result.current).toBeUndefined();
  rerender(true);
  expect(result.current?.[0].referenced).toEqual(["src/c.ts"]);
});

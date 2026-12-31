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
  vi.unstubAllGlobals();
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

it("skips unbound workspaces and keeps small ordinary chat links synchronous", () => {
  const turns = history("src/c.ts");
  const { result, rerender } = renderHook(
    (enabled: boolean) => useArtifactIndices(turns, enabled, false),
    { initialProps: false },
  );
  expect(result.current).toBeUndefined();
  rerender(true);
  expect(result.current?.[0].referenced).toEqual(["src/c.ts"]);
});

class OutputWorker {
  static started: OutputWorker[] = [];
  postMessage = vi.fn();
  terminate = vi.fn();
  onmessage?: (event: {
    data: { files: string[]; directories: string[]; unknown: string[] };
  }) => void;
  constructor() {
    OutputWorker.started.push(this);
  }
  complete(path: string) {
    this.onmessage?.({ data: { files: [path], directories: [], unknown: [] } });
  }
}

function largeHistory() {
  const turns = history("src/large.ts");
  const tool = turns[0]!.items[0]!;
  if (tool.kind !== "toolCall") throw Error("expected tool");
  turns[0]!.items = [{ ...tool, rawOutput: { output: "x".repeat(65536) } }];
  return turns;
}

it("offloads a single large output and drops a late result after switching sessions", () => {
  vi.useFakeTimers();
  OutputWorker.started = [];
  vi.stubGlobal("Worker", OutputWorker);
  const first = largeHistory();
  const second = largeHistory();
  const { result, rerender, unmount } = renderHook(
    (turns: ChatTurn[]) => useArtifactIndices(turns, true, true),
    { initialProps: first },
  );
  const old = OutputWorker.started[0]!;
  expect(old.postMessage).toHaveBeenCalledWith({
    tool: first[0]!.items[0],
    matchCase: false,
  });
  expect(result.current).toBeUndefined();
  rerender([...first]);
  expect(OutputWorker.started).toHaveLength(1);
  rerender(second);
  expect(old.terminate).toHaveBeenCalled();
  act(() => old.complete("src/stale.ts"));
  expect(result.current).toBeUndefined();
  const current = OutputWorker.started[1]!;
  act(() => current.complete("src/new.ts"));
  act(() => vi.runAllTimers());
  expect(current.terminate).toHaveBeenCalled();
  expect(result.current?.[0].referenced).toEqual(["src/new.ts"]);
  const index = result.current;
  unmount();
  const reopened = renderHook(() => useArtifactIndices(second, true, true));
  expect(reopened.result.current).toBe(index);
  expect(OutputWorker.started).toHaveLength(2);
});

it("preserves file links if the webview cannot create workers", () => {
  vi.useFakeTimers();
  vi.stubGlobal("Worker", undefined);
  const turns = largeHistory();
  const { result } = renderHook(() => useArtifactIndices(turns, true, true));
  act(() => vi.runAllTimers());
  expect(result.current?.[0].referenced).toContain("src/large.ts");
});

it("also defers a single oversized output in the desktop history view", () => {
  vi.useFakeTimers();
  OutputWorker.started = [];
  vi.stubGlobal("Worker", OutputWorker);
  const turns = largeHistory();
  const { result } = renderHook(() => useArtifactIndices(turns, true, false));
  expect(result.current).toBeUndefined();
  act(() => OutputWorker.started[0]!.complete("src/desktop.ts"));
  act(() => vi.runAllTimers());
  expect(result.current?.[0].referenced).toEqual(["src/desktop.ts"]);
});

it("keeps links only for the identical prefix while another turn is pending", () => {
  vi.useFakeTimers();
  const first = history("src/a.ts")[0]!;
  first.items = first.items.slice(0, 1);
  const next = { ...history("src/b.ts")[0]!, id: "next" };
  const { result, rerender } = renderHook(
    (turns: ChatTurn[]) => useArtifactIndices(turns, true, true),
    { initialProps: [first] },
  );
  const original = result.current?.[0];
  expect(original?.referenced).toEqual(["src/a.ts"]);
  rerender([first, next]);
  expect(result.current?.[0]).toBe(original);
  expect(result.current?.[1]).toBeUndefined();
  rerender([{ ...first }, next]);
  expect(result.current).toBeUndefined();
  act(() => vi.runAllTimers());
  expect(result.current?.[1].referenced).toEqual(["src/a.ts", "src/b.ts"]);
});

it("keeps reopened single-turn links while indexing a follow-up", () => {
  vi.useFakeTimers();
  const first = history("src/a.ts")[0]!;
  first.items = first.items.slice(0, 1);
  const previous = renderHook(() => useArtifactIndices([first], true, true));
  const index = previous.result.current?.[0];
  expect(index?.referenced).toEqual(["src/a.ts"]);
  previous.unmount();

  const { result, rerender } = renderHook(
    (turns: ChatTurn[]) => useArtifactIndices(turns, true, true),
    { initialProps: [first] },
  );
  const next = { ...history("src/b.ts")[0]!, id: "next" };
  rerender([first, next]);
  expect(result.current?.[0]).toBe(index);
  expect(result.current?.[1]).toBeUndefined();
  rerender([{ ...first }, next]);
  expect(result.current).toBeUndefined();
  act(() => vi.runAllTimers());
  expect(result.current?.[1].referenced).toEqual(["src/a.ts", "src/b.ts"]);
});

it("reads the same history again once it is known to be about a server", () => {
  const turns = history("src/Foo.ts\nsrc/foo.ts");
  const { result, rerender } = renderHook(
    (matchCase: boolean) => useArtifactIndices(turns, true, false, matchCase),
    { initialProps: false },
  );
  expect(result.current?.[0].referenced).toEqual(["src/Foo.ts"]);
  rerender(true);
  expect(result.current?.[0].referenced).toEqual(["src/Foo.ts", "src/foo.ts"]);
  rerender(false);
  expect(result.current?.[0].referenced).toEqual(["src/Foo.ts"]);
});

it("parses a large output again when the way of comparing paths changes", () => {
  vi.useFakeTimers();
  OutputWorker.started = [];
  vi.stubGlobal("Worker", OutputWorker);
  const turns = largeHistory();
  const { result, rerender } = renderHook(
    (matchCase: boolean) => useArtifactIndices(turns, true, false, matchCase),
    { initialProps: false },
  );
  rerender(true);
  const [local, server] = OutputWorker.started;
  expect(local!.terminate).toHaveBeenCalled();
  expect(server!.postMessage).toHaveBeenCalledWith({
    tool: turns[0]!.items[0],
    matchCase: true,
  });
  act(() => server!.complete("src/server.ts"));
  act(() => vi.runAllTimers());
  expect(result.current?.[0].referenced).toEqual(["src/server.ts"]);
});

import { useEffect, useMemo, useReducer, useState } from "react";
import type { ChatToolCall, ChatTurn } from "@ora/chat";
import {
  collectCumulativeArtifactIndices,
  pendingToolOutputs,
  rememberToolArtifacts,
  needsToolArtifacts,
  toolArtifacts,
  type SessionArtifactIndex,
  type TurnArtifactCacheEntry,
} from "./artifact-index";

import { preparePathLookup } from "./classify";
import { cachePerPathCase } from "./path-case";
import type { ToolOutputArtifacts } from "./tool-output-paths";
import type { ToolOutputRequest } from "./tool-output.worker";

// A frame budget cannot preempt one long parse. Measure common ACP text
// fields without serializing the entire tool on the render thread.
function isLarge(tool: ChatToolCall) {
  let size = 0;
  for (const part of tool.content) {
    if (part.type === "content" && part.content.type === "text")
      size += part.content.text.length;
  }
  const raw = tool.rawOutput;
  const output =
    raw && typeof raw === "object" && "output" in raw ? raw.output : raw;
  if (typeof output === "string") size += output.length;
  return size >= 32 * 1024;
}

// Single-turn conversations have no prior turns to invalidate their index.
// Keep only the final index, never a cumulative chain or a session identifier.
const singleTurnCache = cachePerPathCase<ChatTurn, SessionArtifactIndex[]>();

/** Keep bulk transcript parsing out of the first paint. Publish complete
 * indices only, so paths never inherit a partial or previous session's verdict.
 * `matchCase` is for a project on a server, whose paths are case-sensitive. */
export function useArtifactIndices(
  turns: ChatTurn[],
  enabled: boolean,
  embedded: boolean,
  matchCase = false,
) {
  const [caches] = useState(() => ({
    caseSensitive: new Map<string, TurnArtifactCacheEntry>(),
    caseInsensitive: new Map<string, TurnArtifactCacheEntry>(),
  }));
  const cache = matchCase ? caches.caseSensitive : caches.caseInsensitive;
  const singleTurnIndices = singleTurnCache(matchCase);
  const [finished, setFinished] = useState<symbol>();
  const [, refresh] = useReducer((value: number) => value + 1, 0);
  const batch = useMemo(() => {
    if (!enabled) return null;
    const tools = pendingToolOutputs(turns, matchCase);
    // Keep small incremental updates synchronous to avoid flickering links.
    const large = tools.filter(isLarge);
    return (embedded && tools.length >= 8) || large.length
      ? { tools, large, token: Symbol() }
      : null;
  }, [turns, enabled, embedded, matchCase]);

  // Keep processing the same immutable tool when only streaming text changes.
  const large = batch?.large.find((tool) =>
    needsToolArtifacts(tool, matchCase),
  );
  useEffect(() => {
    if (!large) return;
    const tool = large;
    let worker: Worker | undefined;
    let cancelled = false;
    function finish(result?: ToolOutputArtifacts) {
      if (cancelled) return;
      cancelled = true;
      worker?.terminate();
      if (result) rememberToolArtifacts(tool, result, matchCase);
      else toolArtifacts(tool, matchCase);
      refresh();
    }
    try {
      worker = new Worker(new URL("./tool-output.worker.ts", import.meta.url), {
        type: "module",
      });
      worker.onmessage = (event: MessageEvent<ToolOutputArtifacts>) =>
        finish(event.data);
      worker.onerror = (event) => {
        event.preventDefault();
        finish();
      };
      worker.onmessageerror = () => finish();
      worker.postMessage({ tool, matchCase } satisfies ToolOutputRequest);
    } catch {
      finish();
    }
    return () => {
      cancelled = true;
      worker?.terminate();
    };
  }, [large, matchCase]);

  useEffect(() => {
    if (!batch || large) return;
    const { tools, token } = batch;
    const only =
      turns.length === 1 && turns[0]?.status === "completed"
        ? turns[0]
        : undefined;
    function* prepare() {
      for (const tool of tools) {
        toolArtifacts(tool, matchCase);
        yield;
      }
      if (!only || !batch?.large.length || singleTurnIndices.has(only)) return;
      const indices = collectCumulativeArtifactIndices(
        [only],
        cache,
        matchCase,
      );
      yield;
      const index = indices[0]!;
      for (const paths of [
        index.edited,
        index.referenced,
        index.directories,
        index.unknown,
      ]) {
        if (paths && paths.length >= 1024)
          yield* preparePathLookup(paths, matchCase);
      }
      singleTurnIndices.set(only, indices);
    }
    const work = prepare();
    function parseSlice() {
      const deadline = performance.now() + 4;
      do {
        if (work.next().done) {
          setFinished(token);
          return;
        }
      } while (performance.now() < deadline);
      frame = requestAnimationFrame(parseSlice);
    }
    let frame = requestAnimationFrame(parseSlice);
    return () => cancelAnimationFrame(frame);
  }, [batch, large, turns, cache, singleTurnIndices, matchCase]);

  const ready = enabled && (!batch || batch.token === finished);
  return useMemo(() => {
    if (!ready) {
      // Only an unchanged prefix retains its cumulative meaning. Never use a
      // matching turn id alone: different sessions can reuse the same ids.
      if (!enabled || turns.length < 2) return undefined;
      const prefix: SessionArtifactIndex[] = [];
      let parent: TurnArtifactCacheEntry | null = null;
      for (const turn of turns) {
        const entry = cache.get(turn.id);
        if (
          !entry?.cumulative ||
          entry.source !== turn ||
          entry.cumulativeParent !== parent
        )
          break;
        prefix.push(entry.cumulative);
        parent = entry;
      }
      if (prefix.length) return prefix;
      // A reopened single turn can come from the shared WeakMap without
      // populating this mount's cache. Only the same first turn has no parent.
      const first = turns[0];
      return first?.status === "completed"
        ? singleTurnIndices.get(first)
        : undefined;
    }
    const only =
      turns.length === 1 && turns[0]?.status === "completed"
        ? turns[0]
        : undefined;
    const existing = only && singleTurnIndices.get(only);
    if (existing) return existing;
    const indices = collectCumulativeArtifactIndices(turns, cache, matchCase);
    if (only) singleTurnIndices.set(only, indices);
    return indices;
  }, [ready, enabled, turns, cache, singleTurnIndices, matchCase]);
}

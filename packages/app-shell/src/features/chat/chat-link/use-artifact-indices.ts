import { useEffect, useMemo, useState } from "react";
import type { ChatTurn } from "@ora/chat";
import {
  collectCumulativeArtifactIndices,
  pendingToolOutputs,
  toolArtifacts,
  type TurnArtifactCacheEntry,
} from "./artifact-index";

/** Keep bulk transcript parsing out of the first paint. Publish complete
 * indices only, so paths never inherit a partial or previous session's verdict. */
export function useArtifactIndices(
  turns: ChatTurn[],
  enabled: boolean,
  embedded: boolean,
) {
  const [cache] = useState(() => new Map<string, TurnArtifactCacheEntry>());
  const [finished, setFinished] = useState<symbol>();
  const batch = useMemo(() => {
    if (!enabled || !embedded) return null;
    const tools = pendingToolOutputs(turns);
    // Keep small incremental updates synchronous to avoid flickering links.
    return tools.length >= 8 ? { tools, token: Symbol() } : null;
  }, [turns, enabled, embedded]);

  useEffect(() => {
    if (!batch) return;
    const { tools, token } = batch;
    let cursor = 0;
    function parseSlice() {
      const deadline = performance.now() + 4;
      do {
        toolArtifacts(tools[cursor++]!);
      } while (cursor < tools.length && performance.now() < deadline);
      if (cursor < tools.length) frame = requestAnimationFrame(parseSlice);
      else setFinished(token);
    }
    let frame = requestAnimationFrame(parseSlice);
    return () => cancelAnimationFrame(frame);
  }, [batch]);

  const ready = enabled && (!batch || batch.token === finished);
  return useMemo(
    () => (ready ? collectCumulativeArtifactIndices(turns, cache) : undefined),
    [ready, turns, cache],
  );
}

import { useMemo, useRef, useState, useCallback } from "react";
import type { Viewport } from "@xyflow/react";
import {
  buildOverview,
  type FoldMode,
  type StageGraph,
} from "./stage-overview-layout";

/** The run workspace owns the selection across Theater remounts. */
export function useStageFold(key: string, run = false) {
  const initial: FoldMode = run ? { kind: "overview" } : { kind: "all" };
  const [view, setView] = useState({ key, mode: initial });
  const viewport = useRef<{ mode: FoldMode; value: Viewport } | undefined>(
    undefined,
  );
  if (view.key !== key) setView({ key, mode: initial });
  const mode = view.key === key ? view.mode : initial;
  const saved = useCallback(
    () =>
      viewport.current?.mode === mode ? viewport.current.value : undefined,
    [mode],
  );
  const remember = useCallback(
    (value?: Viewport) => {
      viewport.current = value ? { mode, value } : undefined;
    },
    [mode],
  );
  return {
    mode,
    saved,
    remember,
    change: (next: FoldMode) => {
      setView({ key, mode: next });
    },
  };
}
export type StageFold = ReturnType<typeof useStageFold>;
export type Overview = NonNullable<ReturnType<typeof buildOverview>>;
export function useStageOverview(graph: StageGraph | null, fold: StageFold) {
  return useMemo(
    () => (graph ? buildOverview(graph, fold.mode) : null),
    [graph, fold.mode],
  );
}

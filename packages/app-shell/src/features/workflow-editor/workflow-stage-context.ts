import { createContext, useContext } from "react";
import {
  stageColor,
  type Stage,
  type StageLayout,
  readStages,
} from "./workflow-stages";
type Projection = ReturnType<typeof readStages>;
export const StageEditContext = createContext<{
  projection: Projection;
  ids: string[];
  change: (layout?: StageLayout) => void;
} | null>(null);

export type Mark = { stage: Stage; index: number };
export const StageContext = createContext<{
  marks: Map<string, Mark>;
  fold?: import("./use-stage-fold").StageFold;
  active?: string;
  layout: ReturnType<typeof readStages>["layout"];
  select: (id?: string) => void;
} | null>(null);

export function useStageMap() {
  return useContext(StageContext);
}
export function useStageDimmed(id: string) {
  const ctx = useStageMap();
  return !!ctx?.active && ctx.marks.get(id)?.stage.id !== ctx.active;
}

/** Returns the shared visual stage color without exposing the stage map internals. */
export function useStageSurfaceColor(id: string): string | undefined {
  const mark = useStageMap()?.marks.get(id);
  return mark === undefined ? undefined : stageColor(mark.stage.color);
}

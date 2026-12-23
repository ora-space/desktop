import { createContext, useContext } from "react";
import type { Stage, StageLayout, readStages } from "./workflow-stages";
type Projection = ReturnType<typeof readStages>;
export const StageEditContext = createContext<{
  projection: Projection;
  ids: string[];
  change: (layout?: StageLayout) => void;
} | null>(null);

export type Mark = { stage: Stage; index: number };
export const StageContext = createContext<{
  marks: Map<string, Mark>;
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

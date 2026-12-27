import { createContext } from "react";
import type { WorkflowCapabilities } from "@ora/workflow-mock";

// One editor owns the queries. Hundreds of canvas cards must not each subscribe to
// the same plugin, role and skill lists or re-resolve plugins on pointer movement.
export const SummaryCatalog = createContext<
  | (Pick<WorkflowCapabilities, "resolveSkill" | "skills" | "mcps"> &
      Partial<Pick<WorkflowCapabilities, "agentModels">>)
  | null
>(null);

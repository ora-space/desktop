import { createContext, useContext } from "react";
import type {
  WorkflowAgentModel,
  WorkflowAgentConfig,
} from "@ora/workflow-mock";
import type { WorkflowAgentModelsCatalog } from "../../state/hooks/use-workflow-agent-models";
import { needsExecutorChoice } from "../../state/data/workflow-executor";

type Executor = WorkflowAgentConfig["executor"];
const code = "official/ora-space.codeagent";
export type Preview = (request: Executor) => WorkflowAgentModel | undefined;
export const noPreview: Preview = () => undefined;
export const LocalModelPreview = createContext<Preview>(noPreview);
export function useLocalModelPreview() {
  return useContext(LocalModelPreview);
}

// This is a display projection only. The runtime still owns admission and the actual binding.
function candidateOrder(
  catalog: WorkflowAgentModelsCatalog,
  preferred?: string | null,
) {
  return [
    ...new Set([
      code,
      ...(preferred?.trim() ? [preferred.trim()] : []),
      ...Object.keys(catalog.cliStatus).sort(),
    ]),
  ];
}

function firstCandidate(catalog: WorkflowAgentModelsCatalog, order: string[]) {
  const { modelsByCli, cliStatus, defaultIds } = catalog;
  for (const id of order) {
    const status = cliStatus[id];
    if (status?.isLoading) return "loading";
    if (status?.isError) return "unknown";
    const models = modelsByCli.get(id);
    const candidate =
      models?.find((m) => m.modelId === defaultIds?.get(id)) ??
      models?.find((m) => m.modelId.trim());
    if (candidate) return candidate;
  }
  return "empty";
}

export function localModelPreview(
  catalog: WorkflowAgentModelsCatalog,
  preferred?: string | null,
  plugins?: { isPending: boolean; isLoadingError: boolean },
): Preview {
  if (plugins?.isPending || plugins?.isLoadingError) return noPreview;
  const { modelsByCli, cliStatus } = catalog;
  const order = candidateOrder(catalog, preferred);
  return (request) => {
    if (needsExecutorChoice(request)) return;
    const agent = request.agentCli.trim();
    if (catalog.isLoading || catalog.previewBlocked) return;
    const original = cliStatus[agent];
    if (
      original?.isError ||
      original?.isLoading ||
      modelsByCli.get(agent)?.some((m) => m.modelId === request.modelId)
    )
      return;
    const match = firstCandidate(catalog, request.onlyAgent ? [agent] : order);
    return typeof match === "string" ? undefined : match;
  };
}

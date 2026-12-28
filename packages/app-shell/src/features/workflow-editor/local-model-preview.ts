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
export function localModelPreview(
  catalog: WorkflowAgentModelsCatalog,
  preferred?: string | null,
): Preview {
  const { modelsByCli, cliStatus, defaultIds } = catalog;
  const order = [
    ...new Set([
      code,
      ...(preferred?.trim() ? [preferred.trim()] : []),
      ...Object.keys(cliStatus).sort(),
    ]),
  ];
  return (request) => {
    const agent = request.agentCli.trim();
    if (
      needsExecutorChoice(request) ||
      !agent ||
      !request.modelId ||
      catalog.isLoading ||
      catalog.previewBlocked
    )
      return;
    const original = cliStatus[agent];
    if (
      original?.isError ||
      original?.isLoading ||
      modelsByCli.get(agent)?.some((m) => m.modelId === request.modelId)
    )
      return;
    for (const id of request.onlyAgent ? [agent] : order) {
      const status = cliStatus[id];
      if (status?.isLoading || status?.isError) return;
      const models = modelsByCli.get(id);
      const candidate =
        models?.find((m) => m.modelId === defaultIds?.get(id)) ??
        models?.find((m) => m.modelId.trim());
      if (candidate) return candidate;
    }
  };
}

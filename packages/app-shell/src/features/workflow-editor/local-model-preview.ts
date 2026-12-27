import { createContext, useContext } from "react";
import type {
  WorkflowAgentModel,
  WorkflowAgentConfig,
} from "@ora/workflow-mock";
import type { WorkflowAgentModelsCatalog } from "../../state/hooks/use-workflow-agent-models";
import { followsRunner } from "../../state/data/workflow-executor";

type Executor = WorkflowAgentConfig["executor"];
const code = "official/ora-space.codeagent";
export type Preview = (request: Executor) => WorkflowAgentModel | undefined;
export const noPreview: Preview = () => undefined;
export const LocalModelPreview = createContext<Preview>(noPreview);
export const AutomaticModelPreview = createContext<
  WorkflowAgentModel | string | undefined
>(undefined);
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

// Resolve once for the whole editor. Never feed this estimate into the picker state.
export function automaticModelPreview(
  catalog: WorkflowAgentModelsCatalog,
  preferred: string | null | undefined,
  t: (key: string) => string,
): WorkflowAgentModel | string {
  const match = catalog.isLoading
    ? "loading"
    : catalog.previewBlocked || (catalog.isError && catalog.agents.length > 0)
      ? "unknown"
      : firstCandidate(catalog, candidateOrder(catalog, preferred));
  if (match === "loading") return t("settings.workflow.autoModelLoading");
  if (match === "unknown") return t("settings.workflow.autoModelUnknown");
  if (match === "empty") return t("settings.workflow.autoModelEmpty");
  return match;
}

export function localModelPreview(
  catalog: WorkflowAgentModelsCatalog,
  preferred?: string | null,
): Preview {
  const { modelsByCli, cliStatus } = catalog;
  const order = candidateOrder(catalog, preferred);
  return (request) => {
    const agent = request.agentCli.trim();
    if (
      followsRunner(request) ||
      !agent ||
      !request.modelId?.trim() ||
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
    const match = firstCandidate(catalog, request.onlyAgent ? [agent] : order);
    return typeof match === "string" ? undefined : match;
  };
}

import type { WorkflowAgentModelsCatalog } from "../../state/hooks/use-workflow-agent-models";

export function valid(id: unknown): id is string {
  return typeof id === "string" && Boolean(id.trim()) && id.trim() !== "@auto";
}

/** A creation preference is scoped to one Agent, never the runtime fallback order. */
export function newAgentModel(
  catalog: WorkflowAgentModelsCatalog,
  agent: string | null,
  remembered: string | undefined,
) {
  if (!agent || !valid(agent)) return;
  const status = catalog.cliStatus[agent];
  if (
    !status ||
    status.isError ||
    status.isRefetchError ||
    status.isLoading ||
    status.isFetching
  )
    return;
  const models = catalog.modelsByCli.get(agent);
  for (const id of [remembered, catalog.defaultIds?.get(agent)]) {
    if (!id || !valid(id)) continue;
    const model = models?.find((m) => m.agentCli === agent && m.modelId === id);
    if (model) return model;
  }
}

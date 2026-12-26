/** Reserved pair outside the namespace/package grammar. Never persist a local catalog guess. */
export const automaticExecutor = {
  agentCli: "@auto",
  modelId: "@auto",
} as const;

export function followsRunner(executor: {
  agentCli: string;
  modelId: string;
}): boolean {
  return (
    executor.agentCli === automaticExecutor.agentCli &&
    executor.modelId === automaticExecutor.modelId
  );
}

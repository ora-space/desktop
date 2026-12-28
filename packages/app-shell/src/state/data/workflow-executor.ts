/** A missing local plugin is still a complete saved preference. */
export function needsExecutorChoice(
  executor?: {
    agentCli?: string | null;
    modelId?: string | null;
  } | null,
): boolean {
  return [executor?.agentCli, executor?.modelId].some(
    (id) => typeof id !== "string" || !id.trim() || id.trim() === "@auto",
  );
}

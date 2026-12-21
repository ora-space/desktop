/** Returns the semantic icon key for a known Agent command, with a safe fallback. */
export function agentCommandIconName(
  commandName: string,
): "plan" | "mcp" | "skills" | "status" | "review" | "fallback" {
  const iconByCommand: Record<
    string,
    "plan" | "mcp" | "skills" | "status" | "review"
  > = {
    plan: "plan",
    mcp: "mcp",
    skills: "skills",
    status: "status",
    review: "review",
  };
  return Object.prototype.hasOwnProperty.call(iconByCommand, commandName)
    ? iconByCommand[commandName]
    : "fallback";
}

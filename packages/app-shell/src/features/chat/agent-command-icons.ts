/** Returns the semantic icon key for a known Agent command, with a safe fallback. */
export function agentCommandIconName(
  commandName: string,
): "plan" | "mcp" | "skills" | "status" | "review" | "fallback" {
  const iconByCommand = Object.freeze({
    plan: "plan",
    mcp: "mcp",
    skills: "skills",
    status: "status",
    review: "review",
  } as const);
  return Object.prototype.hasOwnProperty.call(iconByCommand, commandName)
    ? iconByCommand[commandName as keyof typeof iconByCommand]
    : "fallback";
}

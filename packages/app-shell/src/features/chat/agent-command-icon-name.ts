/** Returns the semantic icon key for a known Agent command, with a safe fallback. */
export function agentCommandIconName(
  commandName: string,
): AgentCommandIconName {
  const iconByCommand: Record<string, Exclude<AgentCommandIconName, "fallback">> = {
    plan: "plan",
    mcp: "mcp",
    skills: "skills",
    status: "status",
    review: "review",
    "review-branch": "review-branch",
    "review-commit": "review-commit",
    compact: "compact",
    goal: "goal",
    rename: "rename",
    logout: "logout",
    "$circus": "circus",
    "$computer-use:computer-use": "computer-use",
    "$documents:documents": "documents",
    "$pdf:pdf": "pdf",
    "$plan:plan": "plan-skill",
    "$presentations:Presentations": "presentations",
    "$spreadsheets:Spreadsheets": "spreadsheets",
    "$spreadsheets:excel-live-control": "excel-live-control",
    "$template-creator:template-creator": "template",
    "$visualize:visualize": "visualize",
    "$imagegen": "imagegen",
    "$openai-docs": "openai-docs",
    "$review-agent": "review-agent",
    "$skill-creator": "skill-creator",
    "$skill-installer": "skill-installer",
  };
  return Object.prototype.hasOwnProperty.call(iconByCommand, commandName)
    ? iconByCommand[commandName]
    : "fallback";
}

export type AgentCommandIconName =
  | "plan"
  | "mcp"
  | "skills"
  | "status"
  | "review"
  | "review-branch"
  | "review-commit"
  | "compact"
  | "goal"
  | "rename"
  | "logout"
  | "circus"
  | "computer-use"
  | "documents"
  | "pdf"
  | "plan-skill"
  | "presentations"
  | "spreadsheets"
  | "excel-live-control"
  | "template"
  | "visualize"
  | "imagegen"
  | "openai-docs"
  | "review-agent"
  | "skill-creator"
  | "skill-installer"
  | "fallback";

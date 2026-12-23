import type { ChatToolCall } from "@ora/chat";
import { remoteCall } from "./remote-call";

export type ToolCallGroupKind = "exploration" | "changes" | "commands";

/** Maps tool kinds into the activity groups that are safe to summarize together. */
export function toolCallGroupKind(
  tool: ChatToolCall,
): ToolCallGroupKind | null {
  // A skill is no file, and each load has a result of its own to show.
  if (remoteCall(tool)?.tool === "loadSkill") return null;
  switch (tool.toolKind) {
    case "read":
    case "search":
    case "fetch":
      return "exploration";
    case "edit":
    case "move":
    case "delete":
      return "changes";
    case "execute":
      return "commands";
    case "think":
    case "switch_mode":
    case "other":
    case undefined:
      return null;
  }
}

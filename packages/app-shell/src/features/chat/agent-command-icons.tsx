import type { ReactNode } from "react";
import {
  IconActivity,
  IconBolt,
  IconClipboardCheck,
  IconListDetails,
  IconPlugConnected,
  IconTool,
} from "@tabler/icons-react";
import { agentCommandIconName } from "./agent-command-icon-name";

/** Renders the stable 16px icon used for one Agent command row. */
export function AgentCommandIcon({
  commandName,
  className,
}: {
  commandName: string;
  className: string;
}): ReactNode {
  const iconProps = { className, "aria-hidden": "true" as const };
  switch (agentCommandIconName(commandName)) {
    case "plan":
      return <IconListDetails {...iconProps} />;
    case "mcp":
      return <IconPlugConnected {...iconProps} />;
    case "skills":
      return <IconTool {...iconProps} />;
    case "status":
      return <IconActivity {...iconProps} />;
    case "review":
      return <IconClipboardCheck {...iconProps} />;
    case "fallback":
      return <IconBolt {...iconProps} />;
  }
}

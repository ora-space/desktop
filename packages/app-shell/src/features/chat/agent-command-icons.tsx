import type { ReactNode } from "react";
import {
  IconActivity,
  IconBook,
  IconBolt,
  IconChartDots3,
  IconClipboardCheck,
  IconClipboardSearch,
  IconDeviceDesktop,
  IconDownload,
  IconEdit,
  IconFileSpreadsheet,
  IconFileText,
  IconFileTypePdf,
  IconGitBranch,
  IconGitCommit,
  IconLayoutList,
  IconListDetails,
  IconLogout,
  IconMap,
  IconPhoto,
  IconPlugConnected,
  IconPresentation,
  IconSparkles,
  IconTable,
  IconTarget,
  IconTemplate,
  IconTopologyStar,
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
    case "review-branch":
      return <IconGitBranch {...iconProps} />;
    case "review-commit":
      return <IconGitCommit {...iconProps} />;
    case "compact":
      return <IconLayoutList {...iconProps} />;
    case "goal":
      return <IconTarget {...iconProps} />;
    case "rename":
      return <IconEdit {...iconProps} />;
    case "logout":
      return <IconLogout {...iconProps} />;
    case "circus":
      return <IconTopologyStar {...iconProps} />;
    case "computer-use":
      return <IconDeviceDesktop {...iconProps} />;
    case "documents":
      return <IconFileText {...iconProps} />;
    case "pdf":
      return <IconFileTypePdf {...iconProps} />;
    case "plan-skill":
      return <IconMap {...iconProps} />;
    case "presentations":
      return <IconPresentation {...iconProps} />;
    case "spreadsheets":
      return <IconTable {...iconProps} />;
    case "excel-live-control":
      return <IconFileSpreadsheet {...iconProps} />;
    case "template":
      return <IconTemplate {...iconProps} />;
    case "visualize":
      return <IconChartDots3 {...iconProps} />;
    case "imagegen":
      return <IconPhoto {...iconProps} />;
    case "openai-docs":
      return <IconBook {...iconProps} />;
    case "review-agent":
      return <IconClipboardSearch {...iconProps} />;
    case "skill-creator":
      return <IconSparkles {...iconProps} />;
    case "skill-installer":
      return <IconDownload {...iconProps} />;
    case "fallback":
      return <IconBolt {...iconProps} />;
  }
}

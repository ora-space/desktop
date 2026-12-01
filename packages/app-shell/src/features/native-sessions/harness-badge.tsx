import { cn } from "@ora/ui";
import {
  IconBolt,
  IconCode,
  IconCpu,
  IconSparkles,
  IconTerminal2,
} from "@tabler/icons-react";

interface HarnessVisual {
  dotClass: string;
  pillClass: string;
  fallbackLabel: string;
}

/** Visual accents for known harnesses; any future harness falls back cleanly without code edits. */
const KNOWN_VISUALS: Record<string, HarnessVisual> = {
  claude_code: {
    dotClass: "bg-amber-500",
    pillClass:
      "bg-amber-500/12 text-amber-700 border-amber-500/20 dark:text-amber-300",
    fallbackLabel: "Claude Code",
  },
  opencode: {
    dotClass: "bg-sky-500",
    pillClass: "bg-sky-500/12 text-sky-700 border-sky-500/20 dark:text-sky-300",
    fallbackLabel: "OpenCode",
  },
  pi: {
    dotClass: "bg-emerald-500",
    pillClass:
      "bg-emerald-500/12 text-emerald-700 border-emerald-500/20 dark:text-emerald-300",
    fallbackLabel: "Pi Agent",
  },
  codeagentcli: {
    dotClass: "bg-indigo-500",
    pillClass:
      "bg-indigo-500/12 text-indigo-700 border-indigo-500/20 dark:text-indigo-300",
    fallbackLabel: "CodeAgentCLI",
  },
  codex: {
    dotClass: "bg-violet-500",
    pillClass:
      "bg-violet-500/12 text-violet-700 border-violet-500/20 dark:text-violet-300",
    fallbackLabel: "Codex",
  },
};

const DEFAULT_VISUAL: HarnessVisual = {
  dotClass: "bg-muted-foreground",
  pillClass: "bg-muted text-muted-foreground border-border",
  fallbackLabel: "Agent",
};

/** Renders the small glyph for a harness id, falling back to a generic terminal icon. */
function HarnessIcon({
  harnessId,
  className,
}: {
  harnessId: string;
  className?: string;
}) {
  switch (harnessId) {
    case "claude_code":
      return <IconSparkles className={className} />;
    case "opencode":
      return <IconCode className={className} />;
    case "pi":
      return <IconBolt className={className} />;
    case "codex":
      return <IconCpu className={className} />;
    default:
      return <IconTerminal2 className={className} />;
  }
}

/** Minimal colored dot used inside compact sidebar rows where space is tight. */
export function HarnessDot({
  harnessId,
  title,
  className,
}: {
  harnessId: string;
  title?: string;
  className?: string;
}) {
  const visual = KNOWN_VISUALS[harnessId] ?? DEFAULT_VISUAL;
  return (
    <span
      title={title ?? visual.fallbackLabel}
      className={cn(
        "inline-block size-2 shrink-0 rounded-full",
        visual.dotClass,
        className,
      )}
    />
  );
}

/** Compact pill with icon and name used in the detail header and filter popovers. */
export function HarnessBadge({
  harnessId,
  displayName,
  className,
}: {
  harnessId: string;
  displayName?: string;
  className?: string;
}) {
  const visual = KNOWN_VISUALS[harnessId] ?? DEFAULT_VISUAL;
  const label = displayName ?? visual.fallbackLabel ?? harnessId;
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-[11px] font-medium leading-none",
        visual.pillClass,
        className,
      )}
    >
      <HarnessIcon harnessId={harnessId} className="size-3 shrink-0" />
      <span>{label}</span>
    </span>
  );
}

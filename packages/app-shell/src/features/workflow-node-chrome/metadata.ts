import type { ComponentType } from "react";
import {
  IconArrowsJoin2,
  IconArrowRight,
  IconLogout,
  IconBinaryTree,
  IconBolt,
  IconBraces,
  IconCode,
  IconGitMerge,
  IconHierarchy2,
  IconPlayerPlay,
  IconRepeat,
  IconStack2,
  IconUserCheck,
  type IconProps,
} from "@tabler/icons-react";
import type { WorkflowNodeKind } from "@ora/workflow-mock";

export interface WorkflowNodeMetadata {
  kind: WorkflowNodeKind;
  icon: ComponentType<IconProps>;
  tone: string;
}

const WORKFLOW_NODE_METADATA: Record<WorkflowNodeKind, WorkflowNodeMetadata> = {
  start: {
    kind: "start",
    icon: IconPlayerPlay,
    tone: "border border-emerald-500/25 bg-emerald-500/12 text-emerald-700 dark:border-emerald-400/25 dark:bg-emerald-500/15 dark:text-emerald-300",
  },
  agent: {
    kind: "agent",
    icon: IconBolt,
    tone: "border border-indigo-500/25 bg-indigo-500/12 text-indigo-700 dark:border-indigo-400/28 dark:bg-indigo-500/16 dark:text-indigo-300",
  },
  condition: {
    kind: "condition",
    icon: IconBinaryTree,
    tone: "border border-amber-500/28 bg-amber-500/12 text-amber-700 dark:border-amber-400/26 dark:bg-amber-500/15 dark:text-amber-300",
  },
  aggregator: {
    kind: "aggregator",
    icon: IconArrowsJoin2,
    tone: "border border-cyan-500/25 bg-cyan-500/12 text-cyan-700 dark:border-cyan-400/26 dark:bg-cyan-500/15 dark:text-cyan-300",
  },
  tool: {
    kind: "tool",
    icon: IconBraces,
    tone: "border border-teal-500/25 bg-teal-500/12 text-teal-700 dark:border-teal-400/26 dark:bg-teal-500/15 dark:text-teal-300",
  },
  junction: {
    kind: "junction",
    icon: IconGitMerge,
    tone: "border border-lime-500/28 bg-lime-500/12 text-lime-700 dark:border-lime-400/26 dark:bg-lime-500/15 dark:text-lime-300",
  },
  human: {
    kind: "human",
    icon: IconUserCheck,
    tone: "border border-rose-500/25 bg-rose-500/12 text-rose-700 dark:border-rose-400/26 dark:bg-rose-500/15 dark:text-rose-300",
  },
  loop: {
    kind: "loop",
    icon: IconRepeat,
    tone: "border border-sky-500/25 bg-sky-500/12 text-sky-700 dark:border-sky-400/26 dark:bg-sky-500/15 dark:text-sky-300",
  },
  loopExit: {
    kind: "loopExit",
    icon: IconLogout,
    tone: "border border-orange-500/25 bg-orange-500/12 text-orange-700 dark:border-orange-400/26 dark:bg-orange-500/15 dark:text-orange-300",
  },
  iteration: {
    kind: "iteration",
    icon: IconStack2,
    tone: "border border-violet-500/25 bg-violet-500/12 text-violet-700 dark:border-violet-400/26 dark:bg-violet-500/15 dark:text-violet-300",
  },
  script: {
    kind: "script",
    icon: IconCode,
    tone: "border border-blue-500/25 bg-blue-500/12 text-blue-700 dark:border-blue-400/26 dark:bg-blue-500/15 dark:text-blue-300",
  },
  subflow: {
    kind: "subflow",
    icon: IconHierarchy2,
    tone: "border border-fuchsia-500/25 bg-fuchsia-500/12 text-fuchsia-700 dark:border-fuchsia-400/26 dark:bg-fuchsia-500/15 dark:text-fuchsia-300",
  },
  output: {
    kind: "output",
    icon: IconArrowRight,
    tone: "border border-slate-500/22 bg-slate-500/10 text-slate-700 dark:border-slate-400/24 dark:bg-slate-400/14 dark:text-slate-300",
  },
};

/** Resolves stable visual metadata for nodes loaded from mock or future backend data. */
export function getNodeMetadata(kind: WorkflowNodeKind): WorkflowNodeMetadata {
  return WORKFLOW_NODE_METADATA[kind];
}

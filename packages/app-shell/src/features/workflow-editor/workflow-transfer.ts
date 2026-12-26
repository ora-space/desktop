import type { InstalledPlugin, Skill } from "@ora/contracts";
import {
  serializeWorkflowGraph,
  workflowGraphRecord,
  workflowGraphExtensions,
} from "@ora/workflow-runtime";
import {
  localSkillNameForReference,
  localSkillReference,
  rebindWorkflowSkills,
  resolveWorkflowSkill,
  retiredLocalSkillName,
  workflowSkillReferenceKey,
} from "./workflow-skill-reference";
import { localSkillReplacementCandidates } from "./workflow-skill-replacement";
import {
  withSkillDigests,
  workflowSkillDigests,
  type LocalSkillDigests,
} from "./workflow-skill-digest";
import {
  WORKFLOW_NODE_KINDS,
  isWorkflowPromptInactivity,
  workflowAgentCompletionIssues,
  workflowAgentConfigHasHandoffKey,
  workflowAgentFailureBlockIssue,
  type DemoWorkflow,
} from "@ora/workflow-mock";

/** Largest workflow file accepted for preview; larger files are rejected before parsing. */
export const MAX_WORKFLOW_IMPORT_BYTES = 5 * 1024 * 1024;

/** One source line shown around a JSON syntax error. */
export interface WorkflowJsonExcerptLine {
  number: number;
  text: string;
}

/** Where JSON parsing stopped, when the runtime reports a character position. */
export interface WorkflowJsonErrorLocation {
  line: number;
  column: number;
  excerpt: WorkflowJsonExcerptLine[];
}

/** Why a selected file cannot become an import preview. */
export type WorkflowImportFailure =
  | { reason: "invalidJson"; location: WorkflowJsonErrorLocation | null }
  | { reason: "missingName" }
  | { reason: "missingGraph" }
  | { reason: "unknownNodeKind"; kind: string }
  | { reason: "invalidAgentConfig"; nodeTitle: string; detail: string }
  | { reason: "fileTooLarge" };

/** Outcome of reading one exported workflow file before anything is persisted. */
export type WorkflowImportParseResult =
  | { ok: true; workflow: DemoWorkflow; skillDigests: LocalSkillDigests }
  | { ok: false; failure: WorkflowImportFailure };

/** Plugin families a workflow graph references by identity. */
export type WorkflowDependencyKind = "mcp" | "skill";

/**
 * Local readiness of one referenced plugin.
 * `unavailable` means installed but confirmed unusable (invalid package or incomplete
 * configuration). `unknown` means the Skill package could not be read, so readiness is
 * undetermined rather than a confirmed deletion.
 */
export type WorkflowDependencyStatus =
  "installed" | "unavailable" | "unknown" | "missing" | "ambiguous";

/**
 * The action that resolves a non-ready dependency: install a missing MCP or Skill from the
 * marketplace, import a missing local Skill on the Skills page, open an MCP's configuration,
 * inspect an MCP whose package declaration is invalid in the plugin manager, or review a Skill
 * whose package is unusable or could not be read on the Skills page.
 */
export type WorkflowDependencyFix =
  "install" | "importSkill" | "configureMcp" | "manageMcp" | "reviewSkill";

/** One plugin reference aggregated across every Agent node that binds it. */
export interface WorkflowDependency {
  kind: WorkflowDependencyKind;
  /** Graph identity: the full plugin ID for MCP, the stored reference for Skill (catalog ID, plugin ID, or legacy name). */
  id: string;
  /** Catalog display name when installed, otherwise the stored identity. */
  label: string;
  status: WorkflowDependencyStatus;
  /** How to resolve the dependency; `null` once it is installed and usable. */
  fix: WorkflowDependencyFix | null;
  /** True when at least one binding of this plugin is enabled in the graph. */
  enabled: boolean;
  /** Titles of Agent nodes that reference this plugin, in graph order. */
  nodeTitles: string[];
  /** Plugin Skills the user may choose instead of a missing local Skill; absent when none. */
  replacements?: readonly Skill[];
}

/** Counts shown in the import preview so users can recognize the file's content. */
export interface WorkflowTransferSummary {
  nodeCount: number;
  agentCount: number;
  globalVariableCount: number;
}

/** Minimal node shape shared by editor workflows and parsed snapshot envelopes. */
interface WorkflowTransferNode {
  data: {
    kind: string;
    title: string;
    /** `null` is a value JSON graphs can carry; it means the node declares no bindings. */
    agentConfig?: {
      skills?: readonly { skillId: string; enabled: boolean }[];
      mcps?: readonly { mcpId: string; enabled: boolean }[];
    } | null;
  };
}

/** Narrows unknown JSON to a plain object without accepting arrays. */
function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Returns the import-blocking issue of an Agent configuration's completion contract.
 *
 * Only the fields this editor writes conditionally are checked: legacy files without a version
 * still import, while an unsupported version, a version-3 completion, or an unknown declaration
 * field is refused here instead of being silently dropped on the way to the backend.
 */
function agentConfigImportIssue(
  config: unknown,
  scope: "root" | "iteration" | "loop",
): string | null {
  if (!isRecord(config)) {
    return null;
  }
  if (!isWorkflowPromptInactivity(config.promptInactivity)) {
    return "unsupported agentConfig.promptInactivity";
  }
  const version = config.schemaVersion;
  if (
    version !== undefined &&
    version !== 3 &&
    version !== 4 &&
    version !== 5 &&
    version !== 6 &&
    version !== 7 &&
    version !== 8 &&
    version !== 9
  ) {
    return `unsupported agentConfig.schemaVersion ${String(version)}; supported versions are 3 through 9`;
  }
  if (workflowAgentConfigHasHandoffKey(config)) {
    if (version !== 6 && version !== 7 && version !== 8 && version !== 9) {
      return "agentConfig.handoff requires agentConfig.schemaVersion 6";
    }
    if (typeof config.handoff !== "boolean") {
      return "agentConfig.handoff must be a boolean";
    }
  }
  const completionIssues = workflowAgentCompletionIssues(config.completion);
  if (completionIssues.length > 0) {
    return completionIssues[0]!;
  }
  if (
    config.completion != null &&
    version !== 4 &&
    version !== 5 &&
    version !== 6 &&
    version !== 7 &&
    version !== 8 &&
    version !== 9
  ) {
    return "agentConfig.completion requires agentConfig.schemaVersion 4";
  }
  if (
    config.autoAcceptAgentCompletion !== undefined &&
    typeof config.autoAcceptAgentCompletion !== "boolean"
  ) {
    return "agentConfig.autoAcceptAgentCompletion must be a boolean";
  }
  if (
    (config.completionSignal != null ||
      config.autoAcceptAgentCompletion != null) &&
    version !== 4 &&
    version !== 5 &&
    version !== 6 &&
    version !== 7 &&
    version !== 8 &&
    version !== 9
  ) {
    return "agentConfig completion fields require agentConfig.schemaVersion 4";
  }
  return workflowAgentFailureBlockIssue(config, scope);
}

/**
 * Maps a `JSON.parse` failure to a 1-based line/column and nearby lines. V8 reports a
 * character offset as "at position N"; other engines may not, so the location is optional.
 */
function jsonErrorLocation(
  text: string,
  error: unknown,
): WorkflowJsonErrorLocation | null {
  const message = error instanceof Error ? error.message : "";
  const match = /position (\d+)/.exec(message);
  if (match === null) {
    return null;
  }
  const offset = Math.min(Number(match[1]), text.length);
  const before = text.slice(0, offset).split("\n");
  const line = before.length;
  const column = before[before.length - 1].length + 1;
  const lines = text.split("\n");
  const first = Math.max(1, line - 1);
  const last = Math.min(lines.length, line + 1);
  const excerpt: WorkflowJsonExcerptLine[] = [];
  for (let number = first; number <= last; number += 1) {
    excerpt.push({ number, text: lines[number - 1].replace(/\r$/, "") });
  }
  return { line, column, excerpt };
}

/**
 * Validates the envelope written by workflow export. Deep node validation stays with the
 * runtime normalizer and run engine; this only rejects files that cannot be previewed.
 */
export function parseWorkflowImportFile(
  text: string,
): WorkflowImportParseResult {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch (error) {
    return {
      ok: false,
      failure: {
        reason: "invalidJson",
        location: jsonErrorLocation(text, error),
      },
    };
  }
  if (!isRecord(value)) {
    return { ok: false, failure: { reason: "invalidJson", location: null } };
  }
  if (typeof value.name !== "string" || value.name.trim() === "") {
    return { ok: false, failure: { reason: "missingName" } };
  }
  const graph = workflowGraphRecord(value);
  if (
    graph === null ||
    !Array.isArray(graph.nodes) ||
    !Array.isArray(graph.edges)
  ) {
    return { ok: false, failure: { reason: "missingGraph" } };
  }
  const knownKinds: readonly string[] = WORKFLOW_NODE_KINDS;
  for (const node of graph.nodes) {
    const data = isRecord(node) && isRecord(node.data) ? node.data : undefined;
    const kind = data?.kind;
    if (typeof kind !== "string" || !knownKinds.includes(kind)) {
      return {
        ok: false,
        failure: { reason: "unknownNodeKind", kind: String(kind) },
      };
    }
    if (kind === "agent") {
      const scope =
        data?.containerId != null
          ? "loop"
          : isRecord(node) && node.parentId != null
            ? "iteration"
            : "root";
      const detail = agentConfigImportIssue(data?.agentConfig, scope);
      if (detail !== null) {
        return {
          ok: false,
          failure: {
            reason: "invalidAgentConfig",
            nodeTitle:
              typeof data?.title === "string" && data.title.trim() !== ""
                ? data.title
                : String(node && isRecord(node) ? node.id : ""),
            detail,
          },
        };
      }
    }
  }
  return {
    ok: true,
    skillDigests: workflowSkillDigests(value),
    workflow: {
      ...(graph as unknown as DemoWorkflow),
      graphExtensions: workflowGraphExtensions(value, graph, true),
      name: value.name,
      id: typeof value.id === "string" ? value.id : "",
      description:
        typeof graph.description === "string" ? graph.description : "",
      updatedAt: typeof value.updatedAt === "string" ? value.updatedAt : "",
      viewport: isRecord(graph.viewport)
        ? (graph.viewport as unknown as DemoWorkflow["viewport"])
        : { x: 0, y: 0, zoom: 1 },
    },
  };
}

/**
 * Writes an export document as the text of its file.
 *
 * The storage codec chooses the graph shape; exchange identity and digests stay at the root of
 * either shape. Import checks the size before it parses anything, so digests that would push the
 * file over the limit are left out: a reminder must not make the workflow impossible to import.
 */
export function serializeWorkflowExport(
  workflow: DemoWorkflow,
  skillDigests: Readonly<Record<string, string>>,
): string {
  const graphDocument: unknown = JSON.parse(serializeWorkflowGraph(workflow));
  // Keep the graph codec's envelope: Loop containers carry top-level `schemaVersion: 2`, and
  // `failBranch` graphs carry a v3 wrapper with that version inside `graph`. Rebuilding from
  // `workflow` instead would drop the version the import parser requires.
  const document =
    isRecord(graphDocument) &&
    (graphDocument.schemaVersion === 3 || Array.isArray(graphDocument.nodes))
      ? {
          ...graphDocument,
          name: workflow.name,
          id: workflow.id,
          description: workflow.description,
          updatedAt: workflow.updatedAt,
        }
      : workflow;
  const write = (value: object) => `${JSON.stringify(value, null, 2)}\n`;
  const complete = write(withSkillDigests(document, skillDigests));
  return new TextEncoder().encode(complete).length > MAX_WORKFLOW_IMPORT_BYTES
    ? write(document)
    : complete;
}

/** Summarizes executable content; editor annotations are not counted as nodes. */
export function summarizeWorkflowTransfer(workflow: {
  nodes: readonly WorkflowTransferNode[];
  globalVariables?: readonly unknown[];
}): WorkflowTransferSummary {
  return {
    nodeCount: workflow.nodes.length,
    agentCount: workflow.nodes.filter((node) => node.data.kind === "agent")
      .length,
    globalVariableCount: workflow.globalVariables?.length ?? 0,
  };
}

/** Resolves MCP readiness and its fix with the same rules the Agent inspector uses. */
function mcpReadiness(
  plugin: InstalledPlugin | undefined,
): Pick<WorkflowDependency, "status" | "fix"> {
  if (plugin === undefined) {
    return { status: "missing", fix: "install" };
  }
  if (plugin.installationValidity.validity !== "valid") {
    // A broken package declaration cannot be configured; the manager shows its error.
    return { status: "unavailable", fix: "manageMcp" };
  }
  if (
    plugin.configuration.state === "unavailable" ||
    (plugin.configuration.state === "available" &&
      plugin.configuration.completeness !== "complete")
  ) {
    return { status: "unavailable", fix: "configureMcp" };
  }
  return { status: "installed", fix: null };
}

/** Identifies one dependency, so spellings of the same local Skill share a row and a count. */
export function workflowDependencyKey({
  kind,
  id,
}: Pick<WorkflowDependency, "kind" | "id">): string {
  return `${kind}:${kind === "skill" ? workflowSkillReferenceKey(id) : id}`;
}

/**
 * Collects every MCP and Skill binding in the graph, including disabled ones, because
 * import/export preserves disabled bindings and users should see what the file carries.
 * Missing entries sort first so the actionable rows are visible without scrolling.
 */
export function collectWorkflowDependencies(
  nodes: readonly WorkflowTransferNode[],
  plugins: readonly InstalledPlugin[],
  skills: readonly Skill[],
  retiredSkillIds: readonly string[] = [],
  localSkillNames: Readonly<Record<string, string>> = {},
): WorkflowDependency[] {
  const pluginsById = new Map(
    plugins
      .filter((plugin) => plugin.kind === "mcp")
      .map((plugin) => [plugin.id, plugin]),
  );
  const dependencies = new Map<string, WorkflowDependency>();

  /** Adds one reference, merging node titles for repeated bindings. */
  function add(
    kind: WorkflowDependencyKind,
    id: string,
    nodeTitle: string,
    enabled: boolean,
    resolve: () => Pick<
      WorkflowDependency,
      "label" | "status" | "fix" | "replacements"
    >,
  ): void {
    const key = workflowDependencyKey({ kind, id });
    const existing = dependencies.get(key);
    if (existing !== undefined) {
      existing.enabled ||= enabled;
      if (!existing.nodeTitles.includes(nodeTitle)) {
        existing.nodeTitles.push(nodeTitle);
      }
      return;
    }
    dependencies.set(key, {
      kind,
      id,
      enabled,
      nodeTitles: [nodeTitle],
      ...resolve(),
    });
  }

  for (const node of nodes) {
    const config = node.data.agentConfig;
    // Graphs are JSON, so an Agent node can carry an explicit `null` config (and the backend
    // imports such a document as-is). Treat it like a missing binding list rather than
    // dereferencing it, which would take down the report that is rendering.
    if (node.data.kind !== "agent" || config == null) {
      continue;
    }
    for (const binding of config.mcps ?? []) {
      add("mcp", binding.mcpId, node.data.title, binding.enabled, () => {
        const plugin = pluginsById.get(binding.mcpId);
        return {
          label: plugin?.displayName ?? binding.mcpId,
          ...mcpReadiness(plugin),
        };
      });
    }
    for (const binding of config.skills ?? []) {
      // The backend accepts a disabled binding without a `skillId`. It names nothing to install or
      // replace, so it is no dependency, and it stays in the graph untouched.
      if (typeof binding.skillId !== "string") continue;
      add("skill", binding.skillId, node.data.title, binding.enabled, () => {
        const resolved = resolveWorkflowSkill(
          binding.skillId,
          skills,
          retiredSkillIds,
        );
        if (
          resolved.status === "missing" &&
          (binding.skillId.startsWith("local:") ||
            retiredLocalSkillName(
              binding.skillId,
              retiredSkillIds,
              localSkillNames,
            ) !== null)
        ) {
          const replacements = localSkillReplacementCandidates(
            binding.skillId,
            skills,
            retiredSkillIds,
            localSkillNames,
          );
          // The author used a local Skill, so a same-named marketplace result may be unrelated.
          return {
            label:
              localSkillNameForReference(
                binding.skillId,
                retiredSkillIds,
                localSkillNames,
              ) ?? binding.skillId,
            status: "missing",
            ...(replacements.length === 0
              ? { fix: "importSkill" }
              : { fix: null, replacements }),
          };
        }
        if (resolved.status === "missing" || resolved.status === "ambiguous") {
          return {
            label: binding.skillId,
            status: resolved.status,
            fix: resolved.status === "missing" ? "install" : null,
          };
        }
        return {
          label: resolved.skill.name,
          status: resolved.status,
          fix: resolved.status === "installed" ? null : "reviewSkill",
        };
      });
    }
  }

  const rank: Record<WorkflowDependencyStatus, number> = {
    ambiguous: 0,
    missing: 1,
    unknown: 2,
    unavailable: 3,
    installed: 4,
  };
  return [...dependencies.values()].sort(
    (left, right) => rank[left.status] - rank[right.status],
  );
}

/** Replaces characters that are unsafe in file names on any desktop platform. */
function safeFileStem(value: string): string {
  // `\p{Cc}` is the Unicode Control category; property escapes keep control
  // characters out of the regex literal so no-control-regex stays satisfied.
  return value.replace(/[<>:"/\\|?*\p{Cc}]/gu, " ").trim();
}

/**
 * Produces a portable export filename. A published version is embedded before the
 * extension so importing the file proposes the same version again.
 */
export function workflowExportFileName(
  name: string,
  version: string | null = null,
): string {
  const stem = safeFileStem(name);
  const base = stem === "" ? "workflow" : stem;
  const versionStem = version === null ? "" : safeFileStem(version);
  return versionStem === ""
    ? `${base}.reactflow.json`
    : `${base}.${versionStem}.reactflow.json`;
}

/** Applies the backend's user-provided version constraints before proposing a value. */
export function isValidPublishVersion(candidate: string): boolean {
  return !(
    candidate === "" ||
    candidate === "draft" ||
    candidate === "." ||
    candidate === ".." ||
    candidate.length > 128 ||
    [...candidate].some(
      (character) =>
        character === "/" || character === "\\" || character.charCodeAt(0) < 32,
    )
  );
}

/**
 * Picks a publish version for an imported file: prefer the version embedded by export,
 * then the filename stem, then the workflow title, else let the backend mint one.
 */
export function importPublishVersion(
  fileName: string,
  workflowName: string,
): string | null {
  const stem = fileName
    .replace(/\.reactflow\.json$/i, "")
    .replace(/\.json$/i, "")
    .trim();
  const prefix = `${safeFileStem(workflowName)}.`;
  const embedded =
    stem.startsWith(prefix) && stem.length > prefix.length
      ? stem.slice(prefix.length).trim()
      : "";
  const candidate = (
    embedded !== "" ? embedded : stem !== "" ? stem : workflowName
  ).trim();
  return isValidPublishVersion(candidate) ? candidate : null;
}

/** Graph envelope fields a published snapshot contributes to an export document. */
interface WorkflowExportEnvelope {
  stageLayout?: unknown;
  graphExtensions?: DemoWorkflow["graphExtensions"];
  nodes: readonly unknown[];
  edges: readonly unknown[];
  viewport: DemoWorkflow["viewport"];
  annotations: readonly unknown[];
  globalVariables: DemoWorkflow["globalVariables"];
  description?: string;
}

/**
 * Drops editor-only selection from an exported element. Selection is live UI state
 * that the editor keeps on its graph, while an export file is a pure graph document.
 */
function withoutExportedSelection<T extends { selected?: boolean }>(
  element: T,
): T {
  if (element.selected === undefined) {
    return element;
  }
  const exported = { ...element };
  delete exported.selected;
  return exported;
}

/**
 * Builds the exact document written by export: the workflow identity plus either its draft
 * graph or a published snapshot's graph. Shared by the file preview and the save path.
 *
 * `localSkillNames` maps this machine's local Skill IDs to names. Those bindings are written as
 * `local:<name>`; every other reference already means the same thing elsewhere and is kept.
 */
export function workflowExportDocument(
  workflow: DemoWorkflow,
  snapshot: WorkflowExportEnvelope | null,
  localSkillNames: Readonly<Record<string, string>> = {},
): DemoWorkflow {
  const source =
    snapshot === null
      ? workflow
      : {
          id: workflow.id,
          name: workflow.name,
          description: snapshot.description ?? workflow.description,
          updatedAt: workflow.updatedAt,
          stageLayout: snapshot.stageLayout,
          graphExtensions: snapshot.graphExtensions,
          viewport: snapshot.viewport,
          nodes: snapshot.nodes as DemoWorkflow["nodes"],
          edges: snapshot.edges as DemoWorkflow["edges"],
          annotations: snapshot.annotations as DemoWorkflow["annotations"],
          globalVariables: snapshot.globalVariables,
        };
  return {
    ...source,
    annotations: source.annotations?.map(withoutExportedSelection),
    nodes: source.nodes.map((node) =>
      withoutExportedSelection(
        node.data.kind !== "agent" || node.data.agentConfig == null
          ? node
          : {
              ...node,
              data: {
                ...node.data,
                agentConfig: {
                  ...node.data.agentConfig,
                  skills:
                    node.data.agentConfig.skills &&
                    rebindWorkflowSkills(
                      node.data.agentConfig.skills,
                      (skillId) =>
                        Object.hasOwn(localSkillNames, skillId)
                          ? localSkillReference(localSkillNames[skillId]!)
                          : undefined,
                    ),
                },
              },
            },
      ),
    ),
  };
}

/** Formats a byte count the way file sizes are shown next to import file names. */
export function formatWorkflowFileSize(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

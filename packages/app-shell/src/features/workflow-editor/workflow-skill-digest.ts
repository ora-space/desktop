import type { WorkflowDependency } from "./workflow-transfer";
import {
  localSkillReference,
  localSkillReferenceName,
  workflowSkillReferenceKey,
} from "./workflow-skill-reference";

/**
 * Content digests of local Skills, keyed by `workflowSkillReferenceKey` of their reference.
 *
 * A digest only answers whether two copies differ. It never takes part in resolving a reference,
 * and a missing one means nothing can be said.
 */
export type LocalSkillDigests = Readonly<Record<string, string>>;

/** Only complete digests of this algorithm can be compared with the ones computed here. */
const SHA256_DIGEST = /^sha256:[0-9a-f]{64}$/;

/** Reads the digests an exported document carries, ignoring anything this version cannot compare. */
export function workflowSkillDigests(document: unknown): LocalSkillDigests {
  const digests = (document as { skillDigests?: unknown } | null)?.skillDigests;
  if (typeof digests !== "object" || digests === null) return {};
  return Object.fromEntries(
    Object.entries(digests).flatMap(([reference, digest]) =>
      localSkillReferenceName(reference) !== null &&
      typeof digest === "string" &&
      SHA256_DIGEST.test(digest)
        ? [[workflowSkillReferenceKey(reference), digest]]
        : [],
    ),
  );
}

/** Same as {@link workflowSkillDigests} for a stored graph, which may not be valid JSON. */
export function storedWorkflowSkillDigests(graph: string): LocalSkillDigests {
  try {
    return workflowSkillDigests(JSON.parse(graph));
  } catch {
    return {};
  }
}

/** Names the local Skills a document refers to, once per Skill and in a stable order. */
export function localSkillNames(
  dependencies: readonly Pick<WorkflowDependency, "kind" | "id">[],
): string[] {
  return dependencies
    .flatMap(({ kind, id }) => {
      const name = kind === "skill" ? localSkillReferenceName(id) : null;
      return name === null ? [] : [name];
    })
    .sort();
}

/**
 * Adds digests to an export document under the references it uses.
 *
 * The field sits at the top level because several nodes may bind one Skill, and because the editor
 * does not keep unknown top-level fields: it must not outlive the import it was written for.
 */
export function withSkillDigests<T extends object>(
  document: T,
  digests: Readonly<Record<string, string>>,
): T & { skillDigests?: Record<string, string> } {
  const entries = Object.entries(digests).map(([name, digest]) => [
    localSkillReference(name),
    digest,
  ]);
  return entries.length === 0
    ? document
    : { ...document, skillDigests: Object.fromEntries(entries) };
}

/** Lists the installed local Skills whose author had other content, by reference key. */
export function differingLocalSkills(
  dependencies: readonly Pick<WorkflowDependency, "kind" | "id" | "status">[],
  authored: LocalSkillDigests,
  local: LocalSkillDigests,
): ReadonlySet<string> {
  return new Set(
    dependencies.flatMap(({ kind, id, status }) => {
      const key = workflowSkillReferenceKey(id);
      return kind === "skill" &&
        status === "installed" &&
        authored[key] !== undefined &&
        local[key] !== undefined &&
        authored[key] !== local[key]
        ? [key]
        : [];
    }),
  );
}

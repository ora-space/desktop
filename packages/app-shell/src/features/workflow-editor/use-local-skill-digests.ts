import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import { useContractsClient } from "../../contracts-client-context";
import { skillKeys } from "../../state/data/skills";
import type { WorkflowDependency } from "./workflow-transfer";
import { workflowSkillReferenceKey } from "./workflow-skill-reference";
import {
  differingLocalSkills,
  localSkillNames,
  workflowSkillDigests,
  withSkillDigests,
  type LocalSkillDigests,
} from "./workflow-skill-digest";

const NO_DIGESTS: Readonly<Record<string, string>> = {};

/**
 * Digests the named local Skills, keyed by name.
 *
 * Package files can change without any event, so a digest is read again whenever a surface needs
 * it. A failure leaves digests out: they back a reminder and must not block export or import.
 */
export function useLocalSkillDigests(
  names: readonly string[],
): Readonly<Record<string, string>> {
  const client = useContractsClient();
  const query = useQuery({
    queryKey: skillKeys.digests(names),
    queryFn: async () =>
      (await client.skill.digestLocal({ names: [...names] })).digests,
    enabled: names.length > 0,
    retry: false,
    staleTime: 0,
    gcTime: 0,
  });
  // After a failed refresh the query still holds the previous digests, which may no longer be true.
  return query.isError ? NO_DIGESTS : (query.data ?? NO_DIGESTS);
}

/** Compares installed local Skills with the copies the author of an imported document had. */
export function useDifferingLocalSkills(
  dependencies: readonly WorkflowDependency[],
  authored: LocalSkillDigests,
): ReadonlySet<string> {
  // Only Skills the file has a digest for are read, so older files cost nothing.
  const names = useMemo(
    () =>
      localSkillNames(
        dependencies.filter(
          ({ id, status }) =>
            status === "installed" &&
            authored[workflowSkillReferenceKey(id)] !== undefined,
        ),
      ),
    [dependencies, authored],
  );
  const digests = useLocalSkillDigests(names);
  return useMemo(
    () =>
      differingLocalSkills(
        dependencies,
        authored,
        workflowSkillDigests(withSkillDigests({}, digests)),
      ),
    [dependencies, authored, digests],
  );
}

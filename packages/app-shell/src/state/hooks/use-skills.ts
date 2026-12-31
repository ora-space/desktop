import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import type { ServerSkillExclusion, Skill } from "@ora/contracts";
import { useContractsClient } from "../../contracts-client-context";
import { skillKeys } from "../data/skills";

const NO_EXCLUSIONS: Readonly<Record<string, ServerSkillExclusion>> = {};
const NO_RETIRED_SKILLS: readonly string[] = [];

/** Pickers only surface skills whose on-disk package is still usable. */
export function availableSkills(skills: readonly Skill[]): Skill[] {
  return skills.filter((skill) => skill.availability === "available");
}

/** Resolves export names from a Skill catalog response, falling back to visible local Skills. */
export function resolveLocalSkillNamesForExport(
  catalog:
    | {
        skills?: readonly Skill[];
        localSkillNamesForExport?: Readonly<Record<string, string>>;
      }
    | undefined,
): Record<string, string> {
  return (
    catalog?.localSkillNamesForExport ??
    Object.fromEntries(
      (catalog?.skills ?? [])
        .filter((skill) => skill.source.kind === "local")
        .map((skill) => [skill.id, skill.name]),
    )
  );
}

/** Shares the complete response while keeping existing picker consumers on visible entries. */
export function useSkills(enabled = true) {
  const client = useContractsClient();
  const query = useQuery({
    queryKey: skillKeys.skills,
    queryFn: () => client.skill.list({}),
    enabled,
  });
  const localSkillNamesForExport = useMemo(
    () => resolveLocalSkillNamesForExport(query.data),
    [query.data],
  );
  return {
    ...query,
    data: query.data?.skills,
    storageRootReachable: query.data?.storageRootReachable ?? true,
    retiredSkillIds: query.data?.retiredSkillIds ?? NO_RETIRED_SKILLS,
    localSkillNamesForExport,
  };
}

/**
 * The Skills that cannot be used for projects on a server, with the reason.
 *
 * It is empty until the backend has answered. Picking a Skill too early does no harm, because the
 * backend refuses the message.
 */
export function useServerSkillExclusions(enabled: boolean) {
  const client = useContractsClient();
  const query = useQuery({
    queryKey: skillKeys.serverExclusions,
    queryFn: () => client.skill.serverExclusions({}),
    enabled,
  });
  return query.data?.exclusions ?? NO_EXCLUSIONS;
}

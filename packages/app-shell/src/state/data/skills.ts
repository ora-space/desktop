import type { QueryClient } from "@tanstack/react-query";

/** Cache identity owned by skills data; consumers never repeat its tuples. */
export const skillKeys = {
  skills: ["skills"] as const,
  /** Why some cannot be used on servers. Nested under the catalog, whose changes concern it too. */
  serverExclusions: ["skills", "server-exclusions"] as const,
  /** Nested under the catalog, so a package change also drops digests of its old content. */
  digests: (names: readonly string[]) => ["skills", "digests", names] as const,
};

/** Package lifecycle changes can add or remove installed skill projections. */
export function invalidateSkills(queryClient: QueryClient) {
  return queryClient.invalidateQueries({ queryKey: skillKeys.skills });
}

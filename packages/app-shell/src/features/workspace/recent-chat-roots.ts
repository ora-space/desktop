import type { Session } from "@ora/contracts";
import { groupSessionsForSidebar } from "../chat/branch-helpers";
import { entryId } from "../chat/entry-versions";
export function recentChatRoots(
  sessions: readonly Session[],
  selected: string | null,
  matches: (session: Session) => boolean,
  limit: number,
) {
  const { roots, childrenByParentId } = groupSessionsForSidebar(
    sessions,
    selected,
  );
  const visible = new Set<string>();
  let current: string | undefined;
  for (const root of roots) {
    const pending = [root];
    let hit = false;
    while (pending.length) {
      const item = pending.pop()!;
      if (item.id === selected) current = entryId(root);
      if (matches(item)) hit = true;
      pending.push(...(childrenByParentId.get(entryId(item)) ?? []));
    }
    if (hit) visible.add(entryId(root));
  }
  const ids = Array.from(visible).slice(0, limit);
  if (current && visible.has(current) && !ids.includes(current) && ids.length)
    ids[ids.length - 1] = current;
  return { ids: new Set(ids), total: visible.size };
}

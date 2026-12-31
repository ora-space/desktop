import type { Session } from "@ora/contracts";

export const entryId = (s: Session) => s.entryId ?? s.id;
export const unfinished = (s: Session) =>
  s.forkKind === "edit" &&
  s.entryId !== undefined &&
  s.entryId !== s.id &&
  s.editAccepted !== true;
const key = (s: Session) =>
  "ora.session.recent." + s.workspaceId + "." + entryId(s);

export function recentVersions(s: Session): string[] {
  try {
    const ids: unknown = JSON.parse(localStorage.getItem(key(s)) ?? "[]");
    return Array.isArray(ids)
      ? ids.filter((id): id is string => typeof id === "string")
      : [];
  } catch {
    return [];
  }
}
export function rememberVersion(s: Session) {
  if (unfinished(s)) return;
  try {
    localStorage.setItem(
      key(s),
      JSON.stringify([s.id, ...recentVersions(s).filter((id) => id !== s.id)]),
    );
  } catch {
    /* Storage can be disabled. */
  }
}

// Follow the initiating session, never the transcript producer. Replacing an
// earlier question cuts off every later choice from this particular path.
export function versionChoices(
  session: Session,
  sessions: readonly Session[],
  seq: number,
  turn?: number,
) {
  const members = sessions.filter(
    (s) => entryId(s) === entryId(session) && !unfinished(s),
  );
  const byId = new Map(members.map((s) => [s.id, s]));
  // Later edits descend from the chosen version. An edit at an earlier
  // question starts an independent suffix, even if sequence numbers repeat.
  function path(member: Session) {
    let at: Session | undefined = member;
    const seen = new Set<string>();
    let choice: string | undefined;
    let base = entryId(session);
    while (at?.editedFromId && !seen.has(at.id)) {
      seen.add(at.id);
      const [position, anchor] =
        at.forkTurn !== undefined && turn !== undefined
          ? [at.forkTurn, turn]
          : [at.cutoffSeq ?? 0, seq];
      if (position < anchor) {
        base = at.id;
        break;
      }
      if (position === anchor) choice ??= at.id;
      at = byId.get(at.editedFromId);
    }
    return { base, choice: choice ?? base };
  }
  const current = path(session);
  const groups = new Map<string, Session[]>();
  for (const member of members) {
    const { base, choice } = path(member);
    if (base !== current.base) continue;
    const paths = groups.get(choice) ?? [];
    paths.push(member);
    groups.set(choice, paths);
  }
  const recent = recentVersions(session);
  // Session listings are in creation order. Keep the original first.
  return [
    current.base,
    ...[...groups.keys()].filter((id) => id !== current.base),
  ].map((id) => {
    const paths = groups.get(id) ?? [];
    return {
      id,
      active: current.choice === id,
      target: recent.find((r) => paths.some((s) => s.id === r)) ?? id,
    };
  });
}

export function entryRows(
  sessions: readonly Session[],
  selected?: string | null,
) {
  const groups = new Map<string, Session[]>();
  for (const s of sessions) {
    if (unfinished(s)) continue;
    const list = groups.get(entryId(s)) ?? [];
    list.push(s);
    groups.set(entryId(s), list);
  }
  const rows: Session[] = [];
  for (const [id, list] of groups) {
    const original = list.find((s) => s.id === id) ?? list[0]!;
    const last = recentVersions(original)[0];
    const current =
      list.find((s) => s.id === selected) ??
      list.find((s) => s.id === last) ??
      original;
    const number = original.branchNumber;
    const title = original.manualTitle ?? current.title;
    rows.push({
      ...current,
      title,
      branchNumber: number,
      parentSessionId:
        original.forkKind === "edit" && original.entryId === original.id
          ? undefined
          : original.parentSessionId,
      forkKind: original.forkKind,
      forkTurn: original.forkTurn,
      rootSessionId: original.rootSessionId,
    });
  }
  return rows;
}

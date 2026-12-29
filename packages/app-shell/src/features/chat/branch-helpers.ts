import { entryRows, entryId } from "./entry-versions";
import type * as acp from "@agentclientprotocol/sdk";
import type { ChatMessage, ChatTurn } from "@ora/chat";
import type { Session } from "@ora/contracts";

/** Extracts inline image blocks carried by a recorded user message. */
export function extractUserImages(message: ChatMessage): acp.ImageContent[] {
  const blocks = message.structuredContent ?? [];
  const images: acp.ImageContent[] = [];
  for (const block of blocks) {
    if (block.type !== "image") continue;
    images.push(
      block.uri === undefined
        ? { data: block.data, mimeType: block.mimeType }
        : { data: block.data, mimeType: block.mimeType, uri: block.uri },
    );
  }
  return images;
}

/**
 * Reports whether a historical user message referenced files whose contents were not stored in
 * history (only a file summary or non-image attachment block remains).
 */
export function hasUnrestorableFileAttachments(message: ChatMessage): boolean {
  if (/^\s*📎\s+/m.test(message.content)) return true;
  return (message.structuredContent ?? []).some(
    (block) => block.type !== "image",
  );
}

/** Builds the ACP content blocks for an edited/resubmitted user message. */
export function buildPromptBlocks(
  text: string,
  images: acp.ImageContent[],
): acp.ContentBlock[] {
  const trimmed = text.trim();
  return [
    ...(trimmed === "" ? [] : [{ type: "text" as const, text: trimmed }]),
    ...images.map((image) => ({ type: "image" as const, ...image })),
  ];
}

/** Reports whether an edit modifies the original text or inline images. */
export function isEditUnchanged(
  text: string,
  images: acp.ImageContent[],
  original: ChatMessage,
): boolean {
  if (text.trim() !== original.content.trim()) return false;
  const originalImages = extractUserImages(original);
  if (images.length !== originalImages.length) return false;
  return images.every((image, index) => {
    const candidate = originalImages[index];
    return (
      candidate !== undefined &&
      candidate.data === image.data &&
      candidate.mimeType === image.mimeType
    );
  });
}

/** Returns the highest inherited prefix seq of a branch session, or 0. */
export function prefixEndSeq(session: Session | undefined): number {
  const ranges = session?.sourceRanges ?? [];
  const maxEnd = ranges.reduce(
    (highest, range) => Math.max(highest, range.endSeq),
    0,
  );
  return Math.max(0, maxEnd - 1);
}

/**
 * Resolves the lineage anchor `forkFromSeq` from the current session's cutoff and turns.
 *
 * Consecutive edits of an edit branch's first own replacement message keep the original
 * document's lineage anchor while cutting the snapshot from the currently opened session.
 */
export function resolveForkAnchor(
  session: Session | undefined,
  turns: readonly ChatTurn[],
  cutoffSeq: number,
  forkKind: "edit" | "after_turn",
): number {
  if (
    forkKind !== "edit" ||
    session?.forkKind !== "edit" ||
    session.forkFromSeq === undefined
  ) {
    return cutoffSeq;
  }
  const prefixEnd = prefixEndSeq(session);
  if (cutoffSeq <= prefixEnd) return cutoffSeq;
  const firstOwn = turns.find(
    (turn) =>
      turn.userMessageSeq !== undefined && turn.userMessageSeq > prefixEnd,
  );
  return firstOwn?.userMessageSeq === cutoffSeq
    ? session.forkFromSeq
    : cutoffSeq;
}

/**
 * Returns sibling versions sharing the same parent, lineage anchor, and fork kind.
 *
 * When the original producing session still exists it counts as version 1 ahead of
 * the branches; after it is deleted only the surviving branches are counted.
 */
export function branchSiblings(
  session: Session,
  sessions: readonly Session[],
): Session[] {
  if (
    session.parentSessionId === undefined ||
    session.forkFromSeq === undefined
  ) {
    return [session];
  }
  const original = sessions.find(
    (candidate) =>
      candidate.id === session.parentSessionId &&
      candidate.workspaceId === session.workspaceId,
  );
  const branches = sessions.filter(
    (candidate) =>
      candidate.id !== original?.id &&
      candidate.workspaceId === session.workspaceId &&
      candidate.parentSessionId === session.parentSessionId &&
      candidate.rootSessionId === session.rootSessionId &&
      candidate.forkFromSeq === session.forkFromSeq &&
      candidate.forkKind === session.forkKind,
  );
  const siblings = original ? [original, ...branches] : branches;
  return siblings.some((candidate) => candidate.id === session.id)
    ? siblings
    : [session, ...siblings];
}

/** Returns direct child branches of a session in list order. */
export function directBranchChildren(
  session: Session,
  sessions: readonly Session[],
): Session[] {
  return sessions.filter(
    (candidate) =>
      candidate.workspaceId === session.workspaceId &&
      candidate.parentSessionId === session.id,
  );
}

/**
 * Splits one workspace's sessions into top-level rows and children grouped by parent.
 *
 * Branch sessions whose parent was deleted become top-level roots so they remain reachable.
 */
export function groupSessionsForSidebar(
  input: readonly Session[],
  selected?: string | null,
): {
  roots: Session[];
  childrenByParentId: Map<string, Session[]>;
} {
  const rows = entryRows(input, selected);
  const sessions = rows.map((row) => {
    if (!row.branchNumber) return row;
    const root = rows.find((s) => entryId(s) === row.rootSessionId);
    return { ...row, parentSessionId: root?.id ?? row.rootSessionId };
  });
  const ids = new Set(sessions.map((session) => session.id));
  const childrenByParentId = new Map<string, Session[]>();
  for (const session of sessions) {
    const parentId =
      session.parentSessionId && ids.has(session.parentSessionId)
        ? session.parentSessionId
        : null;
    if (!parentId) continue;
    const list = childrenByParentId.get(parentId) ?? [];
    list.push(session);
    childrenByParentId.set(parentId, list);
  }
  const roots = sessions.filter(
    (session) => !session.parentSessionId || !ids.has(session.parentSessionId),
  );
  return { roots, childrenByParentId };
}

/**
 * Collapses surviving sibling branches whose source parent was deleted so one branch
 * acts as the group header and the rest remain reachable under it.
 */
export function collapseOrphanRoots(
  roots: readonly Session[],
): Array<{ session: Session; orphanSiblings: Session[] }> {
  const entries: Array<{ session: Session; orphanSiblings: Session[] }> = [];
  const byDeletedRoot = new Map<
    string,
    { session: Session; orphanSiblings: Session[] }
  >();
  for (const root of roots) {
    if (root.parentSessionId === undefined) {
      entries.push({ session: root, orphanSiblings: [] });
      continue;
    }
    const key = `${root.rootSessionId ?? root.parentSessionId}|${root.parentSessionId}`;
    const existing = byDeletedRoot.get(key);
    if (existing) {
      existing.orphanSiblings.push(root);
      continue;
    }
    const entry = { session: root, orphanSiblings: [] as Session[] };
    byDeletedRoot.set(key, entry);
    entries.push(entry);
  }
  return entries;
}

/** Groups sibling branches sharing one fork point and kind so they collapse together. */
export function groupSiblingsByForkPoint(
  branches: readonly Session[],
): Session[][] {
  const groups = new Map<string, Session[]>();
  for (const branch of branches) {
    const key = `${branch.forkKind ?? ""}:${branch.forkFromSeq ?? -1}`;
    const list = groups.get(key) ?? [];
    list.push(branch);
    groups.set(key, list);
  }
  return Array.from(groups.values());
}

/**
 * Counts leading inherited turns in `turns` for a branch session.
 *
 * Uses the persisted half-open source ranges so a branch whose copied prefix ended before
 * `cutoffSeq` (for example after stripped binding records) still classifies each prefix turn
 * by its original producer.
 */
export function inheritedTurnCount(
  session: Session | undefined,
  turns: readonly ChatTurn[],
): number {
  if (!session || session.parentSessionId === undefined) return 0;
  const ranges = session.sourceRanges ?? [];
  if (ranges.length === 0) return 0;
  let count = 0;
  for (const turn of turns) {
    const seq = turn.userMessageSeq;
    if (seq === undefined) break;
    const range = ranges.find(
      (candidate) => seq >= candidate.startSeq && seq < candidate.endSeq,
    );
    if (range === undefined || range.sourceSessionId === session.id) break;
    count += 1;
  }
  return count;
}

/** Resolves the session that originally produced `seq` inside `session`. */
export function originSessionForSeq(
  session: Session,
  seq: number | undefined,
): string {
  if (seq === undefined) return session.id;
  const range = (session.sourceRanges ?? []).find(
    (candidate) => seq >= candidate.startSeq && seq < candidate.endSeq,
  );
  return range?.sourceSessionId ?? session.id;
}

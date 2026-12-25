import { describe, expect, it } from "vitest";
import type { Session } from "@ora/contracts";
import type { ChatTurn } from "@ora/chat";
import {
  branchSiblings,
  buildPromptBlocks,
  collapseOrphanRoots,
  groupSessionsForSidebar,
  groupSiblingsByForkPoint,
  hasUnrestorableFileAttachments,
  inheritedTurnCount,
  isEditUnchanged,
} from "./branch-helpers";

function session(overrides: Partial<Session> & { id: string }): Session {
  return {
    workspaceId: "ws-1",
    title: overrides.id,
    agentRef: "ora-space.nga",
    status: "stopped",
    historyState: { type: "writable" },
    mcpSelection: { mode: "automatic" },
    ...overrides,
  };
}

function turn(
  id: string,
  userMessageSeq?: number,
  turnEndedSeq?: number,
): ChatTurn {
  return {
    id,
    userMessage: {
      kind: "message",
      id: `msg-${id}`,
      role: "user",
      content: "hello",
      createdAt: 1,
    },
    items: [],
    status: "completed",
    stopReason: "end_turn",
    error: null,
    createdAt: 1,
    ...(userMessageSeq === undefined ? {} : { userMessageSeq }),
    ...(turnEndedSeq === undefined ? {} : { turnEndedSeq }),
  };
}

describe("branch helpers", () => {
  it("groups consecutive edits and turn branches as siblings with the original as version 1", () => {
    const a = session({ id: "a" });
    const b = session({
      id: "b",
      rootSessionId: "a",
      parentSessionId: "a",
      forkFromSeq: 4,
      cutoffSeq: 4,
      forkKind: "edit",
    });
    const c = session({
      id: "c",
      rootSessionId: "a",
      parentSessionId: "a",
      forkFromSeq: 4,
      cutoffSeq: 4,
      forkKind: "edit",
    });
    const branch = session({
      id: "branch",
      rootSessionId: "a",
      parentSessionId: "a",
      forkFromSeq: 4,
      cutoffSeq: 4,
      forkKind: "after_turn",
    });
    expect(branchSiblings(b, [a, b, c, branch]).map((s) => s.id)).toEqual([
      "a",
      "b",
      "c",
    ]);
    expect(branchSiblings(b, [b, c, branch]).map((s) => s.id)).toEqual([
      "b",
      "c",
    ]);
  });

  it("counts inherited turns using half-open source ranges", () => {
    const branch = session({
      id: "b",
      rootSessionId: "a",
      parentSessionId: "a",
      forkFromSeq: 6,
      cutoffSeq: 5,
      forkKind: "edit",
      sourceRanges: [{ sourceSessionId: "a", startSeq: 1, endSeq: 4 }],
    });
    const turns = [turn("t1", 1, 3), turn("t2", 4, 7), turn("t3", 8, 9)];
    expect(inheritedTurnCount(branch, turns)).toBe(1);

    const firstTurnEdit = session({
      id: "c",
      rootSessionId: "a",
      parentSessionId: "a",
      forkFromSeq: 1,
      cutoffSeq: 1,
      forkKind: "edit",
    });
    expect(inheritedTurnCount(firstTurnEdit, [turn("t1", 1, 3)])).toBe(0);
  });

  it("detects unchanged edits across text and inline images", () => {
    const original = {
      kind: "message" as const,
      id: "m1",
      role: "user" as const,
      content: "hello",
      createdAt: 1,
      structuredContent: [
        { type: "image" as const, data: "abc", mimeType: "image/png" },
      ],
    };
    expect(
      isEditUnchanged(
        "hello",
        [{ data: "abc", mimeType: "image/png" }],
        original,
      ),
    ).toBe(true);
    expect(
      isEditUnchanged(
        "hello!",
        [{ data: "abc", mimeType: "image/png" }],
        original,
      ),
    ).toBe(false);
    expect(isEditUnchanged("hello", [], original)).toBe(false);
    expect(buildPromptBlocks("  ", [])).toEqual([]);
    expect(buildPromptBlocks("  next  ", [])).toEqual([
      { type: "text", text: "next" },
    ]);
  });

  it("detects historical file summaries and non-image attachments that cannot be restored", () => {
    const plain = {
      kind: "message" as const,
      id: "m1",
      role: "user" as const,
      content: "check this",
      createdAt: 1,
    };
    expect(hasUnrestorableFileAttachments(plain)).toBe(false);
    expect(
      hasUnrestorableFileAttachments({
        ...plain,
        content: "check this\n\n📎 facts.md",
      }),
    ).toBe(true);
    expect(
      hasUnrestorableFileAttachments({
        ...plain,
        structuredContent: [
          {
            type: "resource_link" as const,
            uri: "file:///tmp/facts.md",
            name: "facts.md",
          },
        ],
      }),
    ).toBe(true);
  });

  it("groups sidebar branches under their parent and keeps orphan branches visible", () => {
    const root = session({ id: "root" });
    const child1 = session({
      id: "c1",
      rootSessionId: "root",
      parentSessionId: "root",
      forkFromSeq: 4,
      forkKind: "after_turn",
    });
    const child2 = session({
      id: "c2",
      rootSessionId: "root",
      parentSessionId: "root",
      forkFromSeq: 4,
      forkKind: "after_turn",
    });
    const orphan = session({
      id: "orphan",
      rootSessionId: "deleted",
      parentSessionId: "deleted",
      forkFromSeq: 2,
      forkKind: "edit",
    });
    const { roots, childrenByParentId } = groupSessionsForSidebar([
      root,
      child1,
      child2,
      orphan,
    ]);
    expect(roots.map((s) => s.id)).toEqual(["root", "orphan"]);
    expect(childrenByParentId.get("root")?.map((s) => s.id)).toEqual([
      "c1",
      "c2",
    ]);
    expect(groupSiblingsByForkPoint([child1, child2])).toHaveLength(1);

    const collapsed = collapseOrphanRoots([root, child1, child2]);
    expect(collapsed.map((entry) => entry.session.id)).toEqual(["root", "c1"]);
    expect(collapsed[1]?.orphanSiblings.map((s) => s.id)).toEqual(["c2"]);
  });
});

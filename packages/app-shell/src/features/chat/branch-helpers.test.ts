import { entryRows, versionChoices, rememberVersion } from "./entry-versions";
import { describe, expect, it } from "vitest";
import type { Session } from "@ora/contracts";
import type { ChatTurn } from "@ora/chat";
import {
  branchSiblings,
  buildPromptBlocks,
  groupSessionsForSidebar,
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

  it("does not infer branch ancestry from an edit when the original is unavailable", () => {
    const root = session({ id: "root" });
    const edited = session({
      id: "edited",
      entryId: "unknown",
      forkKind: "edit",
      editAccepted: true,
      parentSessionId: "root",
    });
    const child = session({
      id: "child",
      forkKind: "after_turn",
      parentSessionId: "edited",
    });
    const tree = groupSessionsForSidebar([root, edited, child]);
    expect(tree.roots.map((s) => s.id)).toEqual(["root", "edited"]);
    expect(tree.childrenByParentId.get("unknown")?.map((s) => s.id)).toEqual([
      "child",
    ]);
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
  });
});

describe("entry navigation", () => {
  const a = session({ id: "a" });
  function edit(id: string, from: string, turn: number, entry = "a") {
    return session({
      id,
      editedFromId: from,
      entryId: entry,
      forkTurn: turn,
      cutoffSeq: turn * 10,
      forkKind: "edit",
      parentSessionId: "a",
      editAccepted: true,
    });
  }
  it("returns to the last suffix and keeps sibling edits out of later questions", () => {
    const b = edit("b", "a", 3),
      f = edit("f", "b", 4),
      g = edit("g", "f", 3),
      d = edit("d", "b", 1);
    const all = [a, b, f, g, d];
    rememberVersion(f);
    expect(versionChoices(g, all, 31, 3).map((x) => x.target)).toEqual([
      "a",
      "f",
      "g",
    ]);
    expect(versionChoices(b, all, 40, 4).map((x) => x.id)).toEqual(["b", "f"]);
    expect(versionChoices(a, all, 40, 4).map((x) => x.id)).toEqual(["a"]);
    rememberVersion(b);
    expect(versionChoices(d, all, 10, 1)[0]?.target).toBe("b");
  });
  it("keeps inherited edits inside the explicit branch and suppresses pending sends", () => {
    const n = session({
      id: "n",
      parentSessionId: "a",
      rootSessionId: "a",
      forkKind: "after_turn",
      branchNumber: 1,
    });
    const e = edit("e", "n", 1, "n");
    const all = [a, n, e, { ...edit("w", "n", 1, "n"), editAccepted: false }];
    expect(entryRows(all, "e").map((x) => [x.id, x.branchNumber])).toEqual([
      ["a", undefined],
      ["e", 1],
    ]);
    expect(versionChoices(n, all, 10, 1).map((x) => x.id)).toEqual(["n", "e"]);
    expect(versionChoices(a, all, 10, 1)).toHaveLength(1);
  });
});

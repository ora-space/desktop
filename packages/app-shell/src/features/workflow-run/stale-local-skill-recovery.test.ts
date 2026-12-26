import { describe, expect, it } from "vitest";
import type {
  InspectWorkflowSkillAmbiguitiesResponse,
  Skill,
  WorkflowStaleLocalSkillGroup,
} from "@ora/contracts";
import { appI18n } from "../../i18n/i18n-instance";
import {
  canAutoRepairStaleLocalSkills,
  frozenLocalSkillRecovery,
  staleLocalSkillBlockingReasons,
  staleLocalSkillNodeIds,
  staleLocalSkillRepairNames,
  staleLocalSkillRepairPlan,
  staleLocalSkillReplacements,
} from "./stale-local-skill-recovery";

function staleGroup(
  overrides: Partial<WorkflowStaleLocalSkillGroup> = {},
): WorkflowStaleLocalSkillGroup {
  return {
    oldReference: "old-local-uuid",
    localSkillName: "review",
    affectedNodes: [{ nodeId: "agent-1", nodeTitle: "评审节点" }],
    candidate: {
      catalogSkillId: "new-local-uuid",
      name: "review",
      source: { kind: "local" },
      availability: "available",
      targetReference: "local:review",
    },
    ...overrides,
  };
}

function inspection(
  staleLocalSkills: WorkflowStaleLocalSkillGroup[],
  overrides: Partial<InspectWorkflowSkillAmbiguitiesResponse> = {},
): InspectWorkflowSkillAmbiguitiesResponse {
  return {
    snapshotId: "snap-1",
    isCurrentPublished: true,
    draftMatchesPublished: true,
    groups: [],
    blockingNodes: [],
    staleLocalSkills,
    ...overrides,
  };
}

describe("stale local Skill auto-repair planning", () => {
  it("plans rewriting every retired ID only when all same-named local targets are usable", () => {
    const safe = inspection([
      staleGroup(),
      staleGroup({
        oldReference: "old-local-uuid-2",
        affectedNodes: [{ nodeId: "agent-2", nodeTitle: "复核节点" }],
      }),
    ]);
    expect(canAutoRepairStaleLocalSkills(safe)).toBe(true);
    const plan = staleLocalSkillRepairPlan(safe);
    expect(plan).toEqual([
      {
        oldReference: "old-local-uuid",
        newReference: "new-local-uuid",
        localSkillName: "review",
      },
      {
        oldReference: "old-local-uuid-2",
        newReference: "new-local-uuid",
        localSkillName: "review",
      },
    ]);
    expect(staleLocalSkillRepairNames(plan!)).toEqual(["review"]);
    expect(staleLocalSkillReplacements(plan!)).toEqual([
      { oldReference: "old-local-uuid", newReference: "new-local-uuid" },
      { oldReference: "old-local-uuid-2", newReference: "new-local-uuid" },
    ]);
    expect(staleLocalSkillNodeIds(safe)).toEqual(["agent-1", "agent-2"]);
  });

  it("never auto-repairs unpublished drafts, historical snapshots, or missing candidates", () => {
    expect(
      canAutoRepairStaleLocalSkills(
        inspection([staleGroup()], { draftMatchesPublished: false }),
      ),
    ).toBe(false);
    expect(
      canAutoRepairStaleLocalSkills(
        inspection([staleGroup()], { isCurrentPublished: false }),
      ),
    ).toBe(false);
    expect(
      canAutoRepairStaleLocalSkills(
        inspection([staleGroup({ candidate: null })]),
      ),
    ).toBe(false);
    expect(
      canAutoRepairStaleLocalSkills(
        inspection([
          staleGroup({
            candidate: {
              catalogSkillId: "new-local-uuid",
              name: "review",
              source: { kind: "local" },
              availability: "unavailable",
              targetReference: "local:review",
            },
          }),
        ]),
      ),
    ).toBe(false);
    expect(
      canAutoRepairStaleLocalSkills(
        inspection([], { draftMatchesPublished: false }),
      ),
    ).toBe(false);
    expect(
      canAutoRepairStaleLocalSkills(
        inspection([staleGroup()], {
          groups: [
            {
              groupKey: "lint",
              displayName: "lint",
              oldReferences: ["lint"],
              affectedNodes: [{ nodeId: "ambiguous-node", nodeTitle: "歧义节点" }],
              candidates: [
                {
                  catalogSkillId: "local-lint-id",
                  name: "lint",
                  source: { kind: "local" },
                  availability: "available",
                  targetReference: "local:lint",
                },
                {
                  catalogSkillId: "plugin:official/p:lint",
                  name: "lint",
                  source: {
                    kind: "plugin",
                    pluginId: "official/p",
                    origin: { kind: "official" },
                  },
                  availability: "available",
                  targetReference: "plugin:official/p:lint",
                },
              ],
            },
          ],
        }),
      ),
    ).toBe(false);
    expect(
      canAutoRepairStaleLocalSkills(
        inspection([staleGroup()], {
          blockingNodes: [{ nodeId: "plugin-node", nodeTitle: "插件节点" }],
        }),
      ),
    ).toBe(false);
  });

  it("explains the blocking cause without exposing catalog UUIDs", async () => {
    await appI18n.changeLanguage("zh-CN");
    const reasons = staleLocalSkillBlockingReasons(
      inspection([staleGroup({ candidate: null })], {
        draftMatchesPublished: false,
      }),
      appI18n.t,
      "、",
    );
    expect(reasons.join("\n")).toContain("当前草稿存在未发布改动");
    expect(reasons.join("\n")).toContain("review");
    expect(reasons.join("\n")).not.toContain("old-local-uuid");
    const coexistenceReasons = staleLocalSkillBlockingReasons(
      inspection([staleGroup()], {
        groups: [
          {
            groupKey: "lint",
            displayName: "lint",
            oldReferences: ["lint"],
            affectedNodes: [{ nodeId: "ambiguous-node", nodeTitle: "歧义节点" }],
            candidates: [
              {
                catalogSkillId: "local-lint-id",
                name: "lint",
                source: { kind: "local" },
                availability: "available",
                targetReference: "local:lint",
              },
              {
                catalogSkillId: "plugin:official/p:lint",
                name: "lint",
                source: {
                  kind: "plugin",
                  pluginId: "official/p",
                  origin: { kind: "official" },
                },
                availability: "available",
                targetReference: "plugin:official/p:lint",
              },
            ],
          },
        ],
      }),
      appI18n.t,
      "、",
    );
    expect(coexistenceReasons.join("\n")).toContain(
      "不会自动修复或弹出消歧弹窗",
    );
  });
});

describe("frozen local Skill recovery guidance", () => {
  const localReview = (overrides: Partial<Skill> = {}): Skill => ({
    id: "old-local-uuid",
    namespace: "local",
    name: "review",
    description: "",
    source: { kind: "local" },
    availability: "available",
    ...overrides,
  });

  it("resolves a portable reference by local name without inferring a conflicting ID", () => {
    expect(frozenLocalSkillRecovery("local:Review", "Review", [])).toBe(
      "reimport-to-continue",
    );
    expect(
      frozenLocalSkillRecovery("local:Review", "Review", [
        localReview({ availability: "unavailable" }),
        localReview({ id: "other", name: "other", availability: "unknown" }),
      ]),
    ).toBe("reimport-to-continue");
    expect(
      frozenLocalSkillRecovery("local:Review", "Review", [
        localReview({ availability: "unknown" }),
      ]),
    ).toBe("read-failed");
  });

  it("ignores a same-named unreadable plugin for a missing local reference", () => {
    expect(
      frozenLocalSkillRecovery("local:review", "review", [
        localReview({
          id: "plugin:official/review-pack:review",
          source: {
            kind: "plugin",
            pluginId: "official/review-pack",
            origin: { kind: "official" },
          },
          availability: "unknown",
        }),
      ]),
    ).toBe("reimport-to-continue");
  });

  it("keeps the editor guidance when a different-ID local Skill exists", () => {
    expect(
      frozenLocalSkillRecovery("old-local-uuid", "review", [
        localReview({ id: "new-local-uuid" }),
      ]),
    ).toBe("different-local-id");
  });

  it("guides re-importing when no local Skill or only the same-ID unavailable Skill exists", () => {
    expect(frozenLocalSkillRecovery("old-local-uuid", "review", [])).toBe(
      "reimport-to-continue",
    );
    expect(
      frozenLocalSkillRecovery("old-local-uuid", "review", [
        localReview({ availability: "unavailable" }),
      ]),
    ).toBe("reimport-to-continue");
  });

  it("reports a read failure when the bound local Skill cannot be read", () => {
    expect(
      frozenLocalSkillRecovery("old-local-uuid", "review", [
        localReview({ availability: "unknown" }),
      ]),
    ).toBe("read-failed");
  });

  it("keeps the editor guidance when a different-ID local Skill coexists with a read failure on the bound ID", () => {
    expect(
      frozenLocalSkillRecovery("old-local-uuid", "review", [
        localReview({ availability: "unknown" }),
        localReview({ id: "new-local-uuid" }),
      ]),
    ).toBe("different-local-id");
  });
});

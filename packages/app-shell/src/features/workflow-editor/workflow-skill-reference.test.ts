import sharedCases from "../../../../../crates/backend/src/workflow/run/prerequisites/skill-reference-cases.json";
import { describe, expect, it } from "vitest";
import type { Skill } from "@ora/contracts";
import { appI18n } from "../../i18n/i18n-instance";
import {
  localSkillNameForReference,
  resolveWorkflowSkill,
  retiredLocalSkillName,
  unresolvedWorkflowSkillLabel,
  workflowSkillInstallQuery,
  workflowSkillLabel,
} from "./workflow-skill-reference";

const fixtures = sharedCases as {
  skills: Omit<Skill, "source" | "description">[];
  cases: { reference: string; status: string; catalogId?: string }[];
};
const skills: Skill[] = fixtures.skills.map((skill) => ({
  ...skill,
  description: "",
  source:
    skill.namespace === "local"
      ? { kind: "local" }
      : {
          kind: "plugin",
          pluginId: skill.namespace,
          origin: { kind: "official" },
        },
}));

describe("workflow Skill references (shared with launch preflight)", () => {
  it.each(fixtures.cases)(
    "$reference resolves as $status",
    ({ reference, status, catalogId }) => {
      const resolved = resolveWorkflowSkill(reference, skills);
      expect(resolved.status).toBe(status);
      if (catalogId)
        expect("skill" in resolved && resolved.skill.id).toBe(catalogId);
    },
  );
  it("keeps unreadable Skill packages unknown instead of unavailable", () => {
    const local: Skill = {
      ...skills[0]!,
      id: "local-locked",
      namespace: "local",
      name: "locked",
      availability: "unknown",
    };
    const plugin: Skill = {
      ...skills[0]!,
      id: "plugin:official/review-pack:locked",
      namespace: "official/review-pack",
      name: "locked",
      source: {
        kind: "plugin",
        pluginId: "official/review-pack",
        origin: { kind: "official" },
      },
      availability: "unknown",
    };
    expect(resolveWorkflowSkill("local-locked", [local])).toEqual({
      status: "unknown",
      skill: local,
    });
    expect(resolveWorkflowSkill("LOCKED", [local])).toEqual({
      status: "unknown",
      skill: local,
    });
    expect(resolveWorkflowSkill(plugin.id, [plugin])).toEqual({
      status: "unknown",
      skill: plugin,
    });
    expect(resolveWorkflowSkill("official/review-pack", [plugin])).toEqual({
      status: "unknown",
      skill: plugin,
    });
  });
  it("does not fall back through a soft-deleted catalog identity", () => {
    expect(
      resolveWorkflowSkill(
        "retired-id",
        [{ ...skills[0]!, id: "other-id", name: "retired-id" }],
        ["retired-id"],
      ),
    ).toEqual({ status: "missing" });
  });
  it("extracts the plugin identity for marketplace recovery", () => {
    expect(
      workflowSkillInstallQuery("plugin:official/review-pack:review"),
    ).toBe("official/review-pack");
    expect(workflowSkillInstallQuery("official/review-pack")).toBe(
      "official/review-pack",
    );
  });
});

describe("workflow Skill labels", () => {
  it("names an unresolved local Skill and its source instead of the stored reference", async () => {
    await appI18n.changeLanguage("zh-CN");
    expect(
      unresolvedWorkflowSkillLabel("local:review", "missing", appI18n.t),
    ).toEqual({
      label: "review · 本地 · 未安装",
      parts: { name: "review", source: ["本地"], status: "未安装" },
    });
    expect(
      unresolvedWorkflowSkillLabel("local:a/b", "missing", appI18n.t),
    ).toEqual({ label: "local:a/b · 未安装" });
  });
  it("names a retired local catalog ID and marks it as needing an update", async () => {
    await appI18n.changeLanguage("zh-CN");
    const names = { "old-local-uuid": "review" };
    expect(
      localSkillNameForReference("old-local-uuid", ["old-local-uuid"], names),
    ).toBe("review");
    expect(localSkillNameForReference("old-local-uuid", [], names)).toBeNull();
    expect(
      retiredLocalSkillName("old-local-uuid", ["old-local-uuid"], names),
    ).toBe("review");
    expect(
      unresolvedWorkflowSkillLabel(
        "old-local-uuid",
        "missing",
        appI18n.t,
        "review",
      ),
    ).toEqual({
      label: "review · 本地 · 需更新",
      parts: { name: "review", source: ["本地"], status: "需更新" },
    });
    // Without known local metadata there is nothing human-readable to show.
    expect(
      unresolvedWorkflowSkillLabel("old-local-uuid", "missing", appI18n.t),
    ).toEqual({ label: "old-local-uuid · 未安装" });
  });
  it("names the plugin and its marketplace without exposing the namespace", async () => {
    await appI18n.changeLanguage("zh-CN");
    const skill: Skill = {
      id: "plugin:marketplace.22222222/arch:archify",
      namespace: "marketplace.22222222/arch",
      name: "archify",
      description: "",
      availability: "available",
      source: {
        kind: "plugin",
        pluginId: "marketplace.22222222/arch",
        origin: {
          kind: "marketplace",
          sourceUrl: "https://github.com/obsismc/marketplace",
          label: "obsismc/marketplace",
        },
      },
    };
    expect([
      workflowSkillLabel(skill, () => "Architect", appI18n.t),
      workflowSkillLabel(
        { ...skill, source: { kind: "local" } },
        () => "unused",
        appI18n.t,
      ),
      workflowSkillLabel(
        { ...skill, availability: "unknown" },
        () => "Architect",
        appI18n.t,
      ),
    ]).toEqual([
      {
        label: "archify · Architect · obsismc/marketplace",
        parts: {
          name: "archify",
          source: ["Architect", "obsismc/marketplace"],
        },
      },
      {
        label: "archify · 本地",
        parts: { name: "archify", source: ["本地"] },
      },
      {
        label: "archify · Architect · obsismc/marketplace · 读取失败",
        parts: {
          name: "archify",
          source: ["Architect", "obsismc/marketplace"],
          status: "读取失败",
        },
      },
    ]);
  });
});

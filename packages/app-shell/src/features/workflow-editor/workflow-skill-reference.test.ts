import sharedCases from "../../../../../crates/backend/src/workflow/run/prerequisites/skill-reference-cases.json";
import { describe, expect, it } from "vitest";
import type { Skill } from "@ora/contracts";
import { appI18n } from "../../i18n/i18n-instance";
import {
  resolveWorkflowSkill,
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
    ]);
  });
});

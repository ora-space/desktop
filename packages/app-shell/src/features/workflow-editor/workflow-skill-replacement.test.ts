import { describe, expect, it } from "vitest";
import type { Skill } from "@ora/contracts";
import {
  chosenLocalSkillReplacement,
  currentLocalSkillReplacement,
  isMissingLocalSkill,
  localSkillReplacementCandidates,
  localSkillReplacementsStillValid,
  plannedLocalSkillReplacements,
  replaceLocalSkills,
} from "./workflow-skill-replacement";
import { skillReferenceReplacements } from "./use-replace-imported-skills";

/** Builds a plugin Skill whose catalog ID follows the backend's `plugin:` form. */
function pluginSkill(
  pluginId: string,
  name: string,
  availability: Skill["availability"] = "available",
): Skill {
  return {
    id: `plugin:${pluginId}:${name}`,
    namespace: pluginId,
    name,
    description: "",
    availability,
    source: { kind: "plugin", pluginId, origin: { kind: "official" } },
  };
}

const review = pluginSkill("official/pack", "review");
const otherReview = pluginSkill("official/other", "Review");
const localReview: Skill = {
  ...review,
  id: "local-uuid",
  namespace: "local",
  source: { kind: "local" },
};
const node = (...skills: { skillId: string; enabled: boolean }[]) => ({
  id: "agent",
  data: { title: "Agent", agentConfig: { prompt: "run", skills } },
});

describe("replacement candidates for a missing local Skill", () => {
  it("offers only usable plugin Skills with the same name", () => {
    const skills = [
      review,
      otherReview,
      pluginSkill("official/broken", "review", "unavailable"),
      pluginSkill("official/locked", "review", "unknown"),
      pluginSkill("official/pack", "lint"),
    ];
    expect(localSkillReplacementCandidates("local:REVIEW", skills)).toEqual([
      review,
      otherReview,
    ]);
    // Only `local:` states that the author used a local Skill.
    expect(localSkillReplacementCandidates("review", [review])).toEqual([]);
    expect(localSkillReplacementCandidates("local:", [review])).toEqual([]);
  });

  it.each(["available", "unavailable", "unknown"] as const)(
    "offers nothing while the local library has the Skill (%s)",
    (availability) => {
      expect(
        localSkillReplacementCandidates("local:review", [
          review,
          { ...localReview, availability },
        ]),
      ).toEqual([]);
    },
  );

  it("preselects a single candidate but never chooses between several", () => {
    expect(chosenLocalSkillReplacement("local:review", [review], {})).toBe(
      review.id,
    );
    expect(
      chosenLocalSkillReplacement("local:review", [review, otherReview], {}),
    ).toBeNull();
    expect(
      chosenLocalSkillReplacement("local:Review", [review, otherReview], {
        "local:review": otherReview.id,
      }),
    ).toBe(otherReview.id);
    expect(
      chosenLocalSkillReplacement("local:review", [review], {
        "local:review": null,
      }),
    ).toBeNull();
  });

  it("plans only confirmed rows and rejects a plan whose candidate is gone", () => {
    const plan = plannedLocalSkillReplacements(
      [
        { id: "local:review", replacements: [review] },
        { id: "local:lint", replacements: [review, otherReview] },
        { id: "official/pack" },
      ],
      {},
    );
    expect(plan).toEqual([{ reference: "local:review", catalogId: review.id }]);
    expect(localSkillReplacementsStillValid(plan, [review])).toBe(true);
    expect(localSkillReplacementsStillValid(plan, [otherReview])).toBe(false);
    // The user imported the local Skill meanwhile, so nothing is missing any more.
    expect(localSkillReplacementsStillValid(plan, [review, localReview])).toBe(
      false,
    );
  });
});

describe("retired local catalog IDs", () => {
  const oldId = "old-local-uuid";
  const retiredIds = [oldId];
  const localSkillNames = { [oldId]: "review" };
  const currentLocal: Skill = {
    ...localReview,
    id: "new-local-uuid",
  };

  it("offers the current same-named local Skill once instead of plugin replacements", () => {
    const skills = [review, currentLocal];
    expect(
      isMissingLocalSkill(oldId, skills, retiredIds, localSkillNames),
    ).toBe(true);
    expect(
      currentLocalSkillReplacement(oldId, skills, retiredIds, localSkillNames),
    ).toEqual(currentLocal);
    expect(
      localSkillReplacementCandidates(
        oldId,
        skills,
        retiredIds,
        localSkillNames,
      ),
    ).toEqual([]);
  });

  it("offers plugin replacements only when no usable same-named local Skill exists", () => {
    expect(
      localSkillReplacementCandidates(
        oldId,
        [review],
        retiredIds,
        localSkillNames,
      ),
    ).toEqual([review]);
    expect(
      localSkillReplacementCandidates(
        oldId,
        [review, { ...currentLocal, availability: "unavailable" }],
        retiredIds,
        localSkillNames,
      ),
    ).toEqual([review]);
  });

  it("validates the current local update target before writing", () => {
    const plan = [{ reference: oldId, catalogId: currentLocal.id }];
    expect(
      localSkillReplacementsStillValid(
        plan,
        [currentLocal],
        retiredIds,
        localSkillNames,
      ),
    ).toBe(true);
    expect(
      localSkillReplacementsStillValid(
        plan,
        [{ ...currentLocal, availability: "unavailable" }],
        retiredIds,
        localSkillNames,
      ),
    ).toBe(false);
    expect(
      localSkillReplacementsStillValid(
        [{ reference: oldId, catalogId: review.id }],
        [review, currentLocal],
        retiredIds,
        localSkillNames,
      ),
    ).toBe(false);
  });

  it("rewrites disabled and duplicate bindings of the retired ID together", () => {
    const result = replaceLocalSkills(
      [
        node(
          { skillId: oldId, enabled: false },
          { skillId: "other", enabled: true },
        ),
        node(
          { skillId: oldId, enabled: true },
          { skillId: currentLocal.id, enabled: false },
        ),
      ],
      [{ reference: oldId, catalogId: currentLocal.id }],
    );
    expect(result).toEqual([
      node(
        { skillId: currentLocal.id, enabled: false },
        { skillId: "other", enabled: true },
      ),
      node({ skillId: currentLocal.id, enabled: true }),
    ]);
  });
});

describe("rewriting bindings", () => {
  const plan = [{ reference: "local:review", catalogId: review.id }];

  it("rewrites every spelling on every node and keeps enabled states", () => {
    const untouched = node(
      { skillId: "review", enabled: true },
      { skillId: "local:lint", enabled: true },
    );
    const result = replaceLocalSkills(
      [
        node(
          { skillId: "lint", enabled: true },
          { skillId: "local:review", enabled: true },
        ),
        node({ skillId: "local:REVIEW", enabled: false }),
        untouched,
      ],
      plan,
    );
    expect(result).toEqual([
      node(
        { skillId: "lint", enabled: true },
        { skillId: review.id, enabled: true },
      ),
      node({ skillId: review.id, enabled: false }),
      untouched,
    ]);
    expect(result[2]).toBe(untouched);
  });

  it("merges a binding the node already had, enabled if either was", () => {
    expect(
      replaceLocalSkills(
        [
          node(
            { skillId: review.id, enabled: false },
            { skillId: "lint", enabled: true },
            { skillId: "local:review", enabled: true },
          ),
        ],
        plan,
      ),
    ).toEqual([
      node(
        { skillId: review.id, enabled: true },
        { skillId: "lint", enabled: true },
      ),
    ]);
  });
});

describe("references sent to the backend", () => {
  const plan = [{ reference: "local:review", catalogId: review.id }];

  it("sends every spelling of a replaced reference, enabled or not, once", () => {
    const graph = {
      nodes: [
        node(
          { skillId: "local:review", enabled: true },
          { skillId: "local:Review", enabled: false },
        ),
        node(
          { skillId: "local:review", enabled: false },
          { skillId: "local:lint", enabled: true },
        ),
        { id: "start", data: { kind: "start", agentConfig: null } },
      ],
    };
    expect(skillReferenceReplacements(JSON.stringify(graph), plan)).toEqual([
      { oldReference: "local:review", newReference: review.id },
      { oldReference: "local:Review", newReference: review.id },
    ]);
  });

  it("skips bindings without a Skill", () => {
    const graph = {
      nodes: [
        {
          data: {
            agentConfig: {
              skills: [
                { enabled: false },
                { skillId: "local:review", enabled: true },
              ],
            },
          },
        },
      ],
    };
    expect(skillReferenceReplacements(JSON.stringify(graph), plan)).toEqual([
      { oldReference: "local:review", newReference: review.id },
    ]);
  });

  it("reads the nodes of a v3 document from its inner graph", () => {
    const graph =
      '{"schemaVersion":3,"name":"Imported","metadata":9007199254740993,' +
      '"graph":{"schemaVersion":2,"nodes":[{"id":"agent","data":{"failureStrategy":"failBranch",' +
      '"agentConfig":{"skills":[{"skillId":"local:review","enabled":false}]}}}],"edges":[]}}';
    expect(skillReferenceReplacements(graph, plan)).toEqual([
      { oldReference: "local:review", newReference: review.id },
    ]);
  });
});

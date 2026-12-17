import { describe, expect, it } from "vitest";
import {
  differingLocalSkills,
  localSkillNames,
  storedWorkflowSkillDigests,
  withSkillDigests,
  workflowSkillDigests,
} from "./workflow-skill-digest";

describe("workflowSkillDigests", () => {
  it("keeps only digests this version can compare, by local Skill", () => {
    expect(
      workflowSkillDigests({
        skillDigests: {
          "local:Review": "sha256:aa",
          "local:future": "blake3:bb",
          "local:broken": 7,
          "plugin:official/review:review": "sha256:cc",
          review: "sha256:dd",
        },
      }),
    ).toEqual({ "local:review": "sha256:aa" });
  });

  it.each([null, {}, { skillDigests: null }, { skillDigests: "sha256:aa" }])(
    "reads nothing from %j",
    (document) => expect(workflowSkillDigests(document)).toEqual({}),
  );

  it("reads nothing from a stored graph that is not JSON", () => {
    expect(storedWorkflowSkillDigests("{")).toEqual({});
  });
});

it("names each local Skill a document refers to", () => {
  expect(
    localSkillNames([
      { kind: "skill", id: "local:review" },
      { kind: "skill", id: "plugin:official/review:review" },
      { kind: "mcp", id: "local:server" },
      { kind: "skill", id: "local:audit" },
    ]),
  ).toEqual(["audit", "review"]);
});

it("adds digests at the top level, and no field without them", () => {
  const document = { nodes: [] };
  expect(withSkillDigests(document, { review: "sha256:aa" })).toEqual({
    nodes: [],
    skillDigests: { "local:review": "sha256:aa" },
  });
  expect(withSkillDigests(document, {})).toBe(document);
});

it("reports a difference only for an installed local Skill with both digests", () => {
  const installed = (id: string) =>
    ({ kind: "skill", id, status: "installed" }) as const;
  const authored = {
    "local:changed": "sha256:aa",
    "local:same": "sha256:bb",
    "local:unreadable": "sha256:cc",
    "local:gone": "sha256:dd",
  };
  const local = {
    "local:changed": "sha256:00",
    "local:same": "sha256:bb",
    "local:unrecorded": "sha256:ee",
    "local:gone": "sha256:00",
  };
  expect(
    differingLocalSkills(
      [
        installed("local:Changed"),
        installed("local:same"),
        installed("local:unreadable"),
        installed("local:unrecorded"),
        { kind: "skill", id: "local:gone", status: "missing" },
      ],
      authored,
      local,
    ),
  ).toEqual(new Set(["local:changed"]));
});

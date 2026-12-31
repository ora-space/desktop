import { describe, expect, it } from "vitest";
import {
  projectStageScope,
  temporaryStageReveals,
} from "./workflow-stage-projection";

describe("projectStageScope", () => {
  it("keeps a ten-node A/B/A chain in three contiguous segments", () => {
    const ids = "a1 a2 a3 a4 b1 b2 b3 a5 a6 a7".split(" ");
    const edges = ids.slice(1).map((target, i) => ({ source: ids[i], target }));
    const stages = new Map(ids.map((id) => [id, id[0]]));
    const view = projectStageScope([...ids].reverse(), edges, stages)!;
    expect(view.links.map((l) => [l.source.members, l.target.members])).toEqual(
      [
        [ids.slice(0, 4), ids.slice(4, 7)],
        [ids.slice(4, 7), ids.slice(7)],
      ],
    );
    expect(view.segments).toHaveLength(3);
  });
  it.each([
    [["a1:b", "b:a2", "a1:a2"], 3],
    [["a1:a2", "b1:b2", "a1:b2", "b1:a2"], 4],
    [["x:a1", "a1:y", "u:a2", "a2:v"], 5],
    [["a1:b", "b:a2", "a2:c1", "c1:c2"], 4],
  ] as const)(
    "projects %j without collapsing a return path",
    (pairs, count) => {
      const edges = pairs.map((pair) => {
        const [source, target] = pair.split(":");
        return { source, target };
      });
      const ids = [...new Set(edges.flatMap((e) => [e.source, e.target]))];
      const stages = new Map(ids.map((id) => [id, id[0]]));
      const view = projectStageScope(ids, edges, stages)!;
      expect(view.segments).toHaveLength(count);
      expect(projectStageScope(ids.reverse(), edges, stages)?.segments).toEqual(
        view.segments,
      );
    },
  );

  it("keeps real endpoints and all original ports on shared links", () => {
    const edges = [
      { source: "start", target: "a", handle: "yes" },
      { source: "start", target: "b", handle: "fail" },
      { source: "a", target: "b", handle: "internal" },
      { source: "b", target: "end", handle: "out" },
    ];
    const view = projectStageScope(
      ["start", "a", "b", "end"],
      edges,
      new Map([
        ["a", "s"],
        ["b", "s"],
      ]),
    )!;
    expect(view.links).toHaveLength(2);
    expect(
      view.links.find((e) => e.source === view.owners.get("start"))?.originals,
    ).toEqual(edges.slice(0, 2));
    expect(view.owners.get("end")?.stageId).toBeUndefined();
  });

  it("rejects duplicate or missing endpoints", () => {
    expect(projectStageScope(["a", "a"], [], new Map())).toBeNull();
    expect(
      projectStageScope(["a"], [{ source: "a", target: "b" }], new Map()),
    ).toBeNull();
  });

  it("preserves DAG order and every crossing edge in 250 seeded graphs", () => {
    let seed = 2785;
    const next = () => (seed = (seed * 16807) % 2147483647);
    for (let run = 0; run < 250; run++) {
      const ids = Array.from({ length: 24 }, (_, i) => String(i));
      const edges = ids.flatMap((source, i) =>
        ids
          .slice(i + 1)
          .filter(() => next() % 9 === 0)
          .map((target) => ({ source, target })),
      );
      const stages = new Map(ids.map((id) => [id, String(next() % 8)]));
      const { segments, links, owners } = projectStageScope(
        ids,
        edges,
        stages,
      )!;
      const remaining = new Set(segments);
      while (remaining.size) {
        const root = [...remaining].find(
          (s) => !links.some((e) => e.target === s && remaining.has(e.source)),
        );
        if (!root) throw new Error("cycle in graph " + run);
        remaining.delete(root);
      }
      const crossing = edges.filter(
        (e) => owners.get(e.source) !== owners.get(e.target),
      );
      const actual = links.flatMap((e) => e.originals);
      expect(actual).toHaveLength(crossing.length);
      expect(new Set(actual)).toEqual(new Set(crossing));
    }
  });
});

describe("temporaryStageReveals", () => {
  it("keeps shared ancestors until both requests have ended", () => {
    const stage = new Set(["outer", "inner"]);
    const location = new Set(["outer", "other"]);
    expect(temporaryStageReveals(stage, location)).toEqual(
      new Set(["outer", "inner", "other"]),
    );
    expect(temporaryStageReveals(stage)).toEqual(new Set(["outer", "inner"]));
    expect(temporaryStageReveals(new Set(), location)).toEqual(
      new Set(["outer", "other"]),
    );
    expect(temporaryStageReveals(new Set())).toBeUndefined();
  });

  it("does not apply a manual stage fold to a separate location request", () => {
    const stage = new Set(["outer"]);
    expect(temporaryStageReveals(stage, stage, stage)).toEqual(stage);
    expect(temporaryStageReveals(stage, undefined, stage)).toEqual(new Set());
  });
});

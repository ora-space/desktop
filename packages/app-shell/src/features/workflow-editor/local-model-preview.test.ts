import { describe, expect, it } from "vitest";
import {
  automaticModelPreview,
  localModelPreview,
} from "./local-model-preview";
import { automaticExecutor } from "../../state/data/workflow-executor";
import type { WorkflowAgentModelsCatalog } from "../../state/hooks/use-workflow-agent-models";

const code = "official/ora-space.codeagent";
const request = Object.freeze({ agentCli: "other/author", modelId: "old" });
function catalog(...ids: string[]): WorkflowAgentModelsCatalog {
  const models = ids.flatMap((agentCli) =>
    ["first", "preferred"].map((modelId) => ({
      agentCli,
      modelId,
      label: agentCli + " · " + modelId,
    })),
  );
  return {
    agents: [],
    agentModels: models,
    modelsByCli: new Map(
      ids.map((id) => [id, models.filter((m) => m.agentCli === id)]),
    ),
    defaultIds: new Map(ids.map((id) => [id, "preferred"])),
    cliStatus: Object.fromEntries(
      ids.map((id) => [id, { isLoading: false, isError: false }]),
    ),
    isLoading: false,
    isError: false,
    refetch: () => {},
  };
}
describe("automatic model display", () => {
  const label = (local: WorkflowAgentModelsCatalog) => {
    const match = automaticModelPreview(local, "personal", (key) => key);
    return typeof match === "string" ? match : match.label;
  };

  it("refreshes the estimate without changing the automatic binding", () => {
    const local = catalog("a", "personal", code);
    expect(label(local)).toBe(code + " · preferred");
    local.modelsByCli.get(code)?.splice(0);
    expect(label(local)).toBe("personal · preferred");
    local.defaultIds = new Map([["personal", "first"]]);
    expect(label(local)).toBe("personal · first");
    expect(label(catalog("a"))).toBe("a · preferred");
    expect(automaticExecutor).toEqual({ agentCli: "@auto", modelId: "@auto" });
  });

  it("distinguishes pending, uncertain and empty catalogs", () => {
    const local = catalog(code, "personal");
    expect(label({ ...local, isLoading: true })).toBe(
      "settings.workflow.autoModelLoading",
    );
    expect(label({ ...local, previewBlocked: true })).toBe(
      "settings.workflow.autoModelUnknown",
    );
    expect(label({ ...catalog(), isError: true })).toBe(
      "settings.workflow.autoModelEmpty",
    );
    local.cliStatus = {
      ...local.cliStatus,
      [code]: { isError: true, isLoading: false },
    };
    expect(label(local)).toBe("settings.workflow.autoModelUnknown");
    expect(label(catalog())).toBe("settings.workflow.autoModelEmpty");
  });
});

describe("marketplace workflow local preview", () => {
  it("keeps priority stable across removal, empty catalogs, default changes and registration order", () => {
    const ids = [code, "personal", "a", "z"];
    // Four states per agent: absent, empty, usable, usable with stale default.
    for (let mask = 0; mask < 256; mask++) {
      const state = (id: string) => (mask >> (2 * ids.indexOf(id))) & 3;
      const expected = ids.find((id) => state(id) >= 2);
      for (const order of [ids, [...ids].reverse()]) {
        const local = catalog(...order.filter((id) => state(id) !== 0));
        const defaults = new Map(local.defaultIds);
        for (const id of ids) {
          if (state(id) === 1) local.modelsByCli.get(id)?.splice(0);
          if (state(id) === 3) defaults.set(id, "retired");
        }
        const preview = localModelPreview(
          { ...local, defaultIds: defaults },
          "personal",
        );
        const result = preview(request);
        expect(result?.agentCli).toBe(expected);
        if (expected)
          expect(result?.modelId).toBe(
            state(expected) === 3 ? "first" : "preferred",
          );
        expect(preview({ ...request, onlyAgent: true })).toBeUndefined();
        if (result) expect(preview(result)).toBeUndefined();
      }
    }
  });
  it("uses the official default and restores the original as soon as available", () => {
    const local = catalog("other/author", "personal", code);
    const resolve = localModelPreview(local, "personal");
    expect(resolve(request)).toMatchObject({
      agentCli: code,
      modelId: "preferred",
    });
    local.modelsByCli
      .get(request.agentCli)
      ?.push({ ...request, label: "Original" });
    expect(resolve(request)).toBeUndefined();
    expect(resolve({ ...request, agentCli: " other/author " })).toBeUndefined();
    expect(resolve(automaticExecutor)).toBeUndefined();
    expect(resolve({ ...request, modelId: "   " })).toBeUndefined();
  });
  it("does not confuse a matching label or a different plugin namespace with an installed preference", () => {
    const local = catalog("community/ora-space.codeagent", "personal", code);
    local.modelsByCli
      .get("personal")
      ?.push({ agentCli: "personal", modelId: "other", label: "old" });
    expect(
      localModelPreview(
        local,
        "personal",
      )({ ...request, agentCli: "personal" }),
    ).toEqual(local.modelsByCli.get(code)?.[1]);
  });
  it("uses the first non-empty ID if the catalog has no declared default", () => {
    const local = catalog(code);
    local.modelsByCli
      .get(code)
      ?.unshift({ agentCli: code, modelId: "  ", label: "Empty" });
    expect(
      localModelPreview({ ...local, defaultIds: new Map() })(request)?.modelId,
    ).toBe("first");
  });
  it("respects a locked agent even if managed discovery is incomplete", () => {
    const local = catalog(request.agentCli, code);
    const failing = {
      ...local,
      cliStatus: {
        ...local.cliStatus,
        [code]: { isLoading: false, isError: true },
      },
    };
    expect(localModelPreview(failing)(request)).toBeUndefined();
    expect(
      localModelPreview(failing)({ ...request, onlyAgent: true })?.agentCli,
    ).toBe(request.agentCli);
  });
  it("never previews a substitute when the only allowed plugin has no models", () => {
    const local = catalog(request.agentCli, code);
    local.modelsByCli.get(request.agentCli)?.splice(0);
    expect(
      localModelPreview(local)({ ...request, onlyAgent: true }),
    ).toBeUndefined();
    expect(localModelPreview(local)(request)?.agentCli).toBe(code);
  });
  it("honors agent boundaries and personal preference", () => {
    const resolve = localModelPreview(catalog("a", "personal"), " personal ");
    expect(resolve(request)?.agentCli).toBe("personal");
    expect(resolve({ ...request, onlyAgent: true })).toBeUndefined();
    expect(
      resolve({ ...request, agentCli: "a", onlyAgent: true })?.agentCli,
    ).toBe("a");
    expect(localModelPreview(catalog("z", "a"))(request)?.agentCli).toBe("a");
  });
  it("never treats incomplete or failed discovery as retirement", () => {
    const local = catalog("personal", request.agentCli);
    expect(
      localModelPreview({ ...local, isLoading: true })(request),
    ).toBeUndefined();
    expect(
      localModelPreview({ ...local, previewBlocked: true })(request),
    ).toBeUndefined();
    expect(localModelPreview(catalog())(request)).toBeUndefined();
    expect(
      localModelPreview({
        ...local,
        cliStatus: {
          ...local.cliStatus,
          [request.agentCli]: { isLoading: false, isError: true },
        },
      })(request),
    ).toBeUndefined();
  });
});

import { describe, expect, it } from "vitest";
import { localModelPreview } from "./local-model-preview";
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
describe("marketplace workflow local preview", () => {
  it.each([
    { isPending: true, isLoadingError: false },
    { isPending: false, isLoadingError: true },
  ])(
    "suppresses fallback while installed plugins are unknown (%o)",
    (plugins) => {
      const available = catalog(code);
      expect(
        localModelPreview(available, code, plugins)(request),
      ).toBeUndefined();
      expect(
        localModelPreview(available, code, {
          isPending: false,
          isLoadingError: false,
        })(request)?.agentCli,
      ).toBe(code);
    },
  );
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
    for (const id of ["", "  ", "@auto"]) {
      expect(resolve({ ...request, agentCli: id })).toBeUndefined();
      expect(resolve({ ...request, modelId: id })).toBeUndefined();
    }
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

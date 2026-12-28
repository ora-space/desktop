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
    for (const id of ["", " ", "@auto"]) {
      expect(resolve({ ...request, agentCli: id })).toBeUndefined();
      expect(resolve({ ...request, modelId: id })).toBeUndefined();
    }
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

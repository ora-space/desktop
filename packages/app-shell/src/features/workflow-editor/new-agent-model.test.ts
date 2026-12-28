import { describe, expect, it, vi } from "vitest";
import { newAgentModel } from "./creation-model";
import type { WorkflowAgentModelsCatalog } from "../../state/hooks/use-workflow-agent-models";

function catalog(): WorkflowAgentModelsCatalog {
  const agentModels = ["first", "default", "remembered", "@auto", " "].map(
    (modelId) => ({
      agentCli: "local/a",
      modelId,
      label: "same name",
    }),
  );
  return {
    agents: [],
    agentModels,
    modelsByCli: new Map([["local/a", agentModels]]),
    defaultIds: new Map([["local/a", "default"]]),
    cliStatus: { "local/a": { isLoading: false, isError: false } },
    isLoading: false,
    isError: false,
    refetch: vi.fn(),
  };
}

describe("new Agent model", () => {
  it("honors the personal preference even when fallback preview is blocked", () => {
    const data = { ...catalog(), previewBlocked: true };
    expect(newAgentModel(data, "local/a", "remembered")?.modelId).toBe(
      "remembered",
    );
    for (const remembered of [
      undefined,
      "retired",
      "@auto",
      " ",
      "same name",
    ]) {
      expect(newAgentModel(data, "local/a", remembered)?.modelId).toBe(
        "default",
      );
    }
  });
  it("ignores corrupt values restored from local preferences", () => {
    for (const raw of ["42", "{}"]) {
      const remembered: string = JSON.parse(raw);
      expect(newAgentModel(catalog(), "local/a", remembered)?.modelId).toBe(
        "default",
      );
    }
  });
  it("never guesses from order, stale data or another provider", () => {
    const data = catalog();
    expect(newAgentModel(data, null, "remembered")).toBeUndefined();
    expect(newAgentModel(data, "local/b", "remembered")).toBeUndefined();
    expect(
      newAgentModel({ ...data, defaultIds: new Map() }, "local/a", "retired"),
    ).toBeUndefined();
    const loading = {
      ...data,
      isLoading: true,
      cliStatus: {
        ...data.cliStatus,
        "local/b": { isLoading: true, isError: false },
      },
    };
    expect(newAgentModel(loading, "local/a", "remembered")?.modelId).toBe(
      "remembered",
    );
    expect(
      newAgentModel({ ...data, cliStatus: {} }, "local/a", "remembered"),
    ).toBeUndefined();
    expect(
      newAgentModel(
        {
          ...data,
          cliStatus: { "local/a": { isLoading: true, isError: false } },
        },
        "local/a",
        "remembered",
      ),
    ).toBeUndefined();
    data.cliStatus["local/a"]!.isError = true;
    expect(newAgentModel(data, "local/a", "remembered")).toBeUndefined();
  });
});

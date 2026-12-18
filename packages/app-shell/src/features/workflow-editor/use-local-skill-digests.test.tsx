import { act, waitFor } from "@testing-library/react";
import { expect, it } from "vitest";
import { createTestClient } from "../../test/contracts-transport";
import {
  createTestQueryClient,
  renderHookWithClient,
} from "../../test/hook-harness";
import { createSkillMemory, skillHandlers } from "../../test/memory/skills";
import { invalidateSkills } from "../../state/data/skills";
import type { WorkflowDependency } from "./workflow-transfer";
import { useDifferingLocalSkills } from "./use-local-skill-digests";

const DEPENDENCIES: WorkflowDependency[] = [
  {
    kind: "skill",
    id: "local:review",
    label: "review",
    status: "installed",
    fix: null,
    nodeTitles: [],
    enabled: true,
  },
];
const AUTHORED = { "local:review": `sha256:${"a".repeat(64)}` };

it("withdraws the reminder when the local Skill can no longer be read", async () => {
  const state = createSkillMemory();
  state.localDigests = { review: `sha256:${"b".repeat(64)}` };
  const handlers = skillHandlers(state);
  let readable = true;
  const client = createTestClient({
    ...handlers,
    digestLocalSkills: async (request) => {
      if (!readable) throw new Error("unreadable");
      return handlers.digestLocalSkills(request);
    },
  });
  const queryClient = createTestQueryClient();
  const { result } = renderHookWithClient(
    () => useDifferingLocalSkills(DEPENDENCIES, AUTHORED),
    client,
    queryClient,
  );
  await waitFor(() =>
    expect(result.current).toEqual(new Set(["local:review"])),
  );

  readable = false;
  await act(() => invalidateSkills(queryClient));
  await waitFor(() => expect(result.current).toEqual(new Set()));

  readable = true;
  await act(() => invalidateSkills(queryClient));
  await waitFor(() =>
    expect(result.current).toEqual(new Set(["local:review"])),
  );
});

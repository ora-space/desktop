import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Skill } from "@ora/contracts";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { WorkflowSkillNodeReplacement } from "./workflow-skill-node-replacement";

vi.mock("../../state/hooks/use-installed-plugins", () => ({
  usePluginSourceName: () => (pluginId: string) => pluginId,
}));

const currentLocal: Skill = {
  id: "new-local-uuid",
  namespace: "local",
  name: "review",
  description: "",
  availability: "available",
  source: { kind: "local" },
};

function renderReplacement(
  actions: Partial<
    Parameters<typeof WorkflowSkillNodeReplacement>[0]["actions"]
  > = {},
) {
  const onReplace = vi.fn(async () => {});
  render(
    <AppI18nProvider>
      <WorkflowSkillNodeReplacement
        reference="old-local-uuid"
        actions={{
          isMissing: () => true,
          candidates: () => [],
          localUpdate: () => currentLocal,
          nodeCount: () => 2,
          onReplace,
          ...actions,
        }}
      />
    </AppI18nProvider>,
  );
  return { onReplace };
}

describe("WorkflowSkillNodeReplacement for a retired local catalog ID", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("zh-CN");
  });

  it("updates every draft node to the current local Skill in one click", async () => {
    const user = userEvent.setup();
    const { onReplace } = renderReplacement();
    await user.click(
      screen.getByRole("button", { name: "更新为当前本地 Skill（2 个节点）" }),
    );
    expect(onReplace).toHaveBeenCalledWith({
      reference: "old-local-uuid",
      catalogId: "new-local-uuid",
    });
    expect(screen.queryByText(/old-local-uuid/)).not.toBeInTheDocument();
  });

  it("falls back to importing when no same-named local Skill exists", async () => {
    renderReplacement({ localUpdate: () => null });
    expect(
      screen.getByRole("button", { name: "去导入 Skill" }),
    ).toBeInTheDocument();
  });

  it("explains an unavailable same-named local Skill while offering replacements", () => {
    const plugin: Skill = {
      id: "plugin:official/pack:review",
      namespace: "official/pack",
      name: "review",
      description: "",
      availability: "available",
      source: {
        kind: "plugin",
        pluginId: "official/pack",
        origin: { kind: "official" },
      },
    };
    renderReplacement({
      localUpdate: () => ({ ...currentLocal, availability: "unavailable" }),
      candidates: () => [plugin],
    });
    expect(screen.getByText(/当前同名本地 Skill 不可用/)).toBeInTheDocument();
    expect(screen.getByRole("combobox")).toBeInTheDocument();
  });

  it("labels plugin replacement choices with the Skill name instead of the retired UUID", () => {
    const plugin: Skill = {
      id: "plugin:official/pack:review",
      namespace: "official/pack",
      name: "review",
      description: "",
      availability: "available",
      source: {
        kind: "plugin",
        pluginId: "official/pack",
        origin: { kind: "official" },
      },
    };
    renderReplacement({
      localUpdate: () => null,
      candidates: () => [plugin],
    });
    expect(screen.getByRole("combobox")).toHaveAccessibleName(/review/);
    expect(screen.queryByText(/old-local-uuid/)).not.toBeInTheDocument();
  });
});

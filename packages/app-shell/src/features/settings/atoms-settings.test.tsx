import { useState } from "react";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "@ora/ui";
import {
  RemoteContractError,
  type CommitSkillImportRequest,
  type PrepareSkillImportRequest,
  type Skill,
  type SkillImportCandidateStatus,
  type SkillImportSession,
} from "@ora/contracts";
import { PlatformProvider } from "../../platform";
import { createChatStore } from "@ora/chat";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import { createAgentMemory, agentHandlers } from "../../test/memory/agents";
import { createSkillMemory, skillHandlers } from "../../test/memory/skills";
import {
  createWorkflowMemory,
  workflowHandlers,
} from "../../test/memory/workflows";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import { createStubPlatform } from "../../test/stub-platform";
import {
  RolesSettings,
  SkillImportDialog,
  SkillsSettings,
} from "./atoms-settings";

/** State for this test surface; no unrelated domain fixtures are initialized. */
function createFixtureState() {
  return { ...createAgentMemory(), ...createSkillMemory() };
}

type FixtureState = ReturnType<typeof createFixtureState>;

/** Explicit domain composition for the behaviors exercised by this test file. */
function createFixtureHandlers(state: FixtureState): TestHandlers {
  return {
    ...agentHandlers(state),
    ...skillHandlers(state),
    getWorkflowAssetImpact: async () => ({ runs: [], unreadable: 0 }),
    ...workflowHandlers(createWorkflowMemory()),
    listInstalledPlugins: async () => ({ plugins: [] }),
  };
}

function renderSettings(
  kind: "agent" | "skill",
  configure?: (handlers: TestHandlers) => void,
  onOpenPlugin?: (pluginId: string) => void,
) {
  const state = createFixtureState();
  if (kind === "agent") {
    state.agents = [
      {
        id: "agent-1",
        namespace: "local",
        name: "review-agent",
        description: "Reviews changes",
      },
    ];
  } else {
    state.skills = [
      {
        id: "skill-1",
        namespace: "local",
        name: "review-skill",
        description: "Reviews changes",
        source: { kind: "local" } as const,
        availability: "available",
      },
    ];
  }
  const clientHandlers: TestHandlers = createFixtureHandlers(state);
  const client = createTestClient(clientHandlers);
  clientHandlers.getAgent = async ({ agentId }) => ({
    agent: {
      ...state.agents.find((agent) => agent.id === agentId)!,
      content: "**Agent instructions**",
    },
  });
  clientHandlers.getSkill = async ({ skillId }) => ({
    skill: {
      ...state.skills.find((skill) => skill.id === skillId)!,
      content: "## Skill instructions",
    },
  });
  configure?.(clientHandlers);
  const Wrapper = createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );

  return render(
    <Wrapper>
      <AppI18nProvider>
        <PlatformProvider adapter={createStubPlatform()}>
          <TooltipProvider>
            {kind === "agent" ? (
              <RolesSettings />
            ) : (
              <SkillsSettings onOpenPlugin={onOpenPlugin} />
            )}
          </TooltipProvider>
        </PlatformProvider>
      </AppI18nProvider>
    </Wrapper>,
  );
}

describe("atom settings content", () => {
  it("loads and updates editable Agent content", async () => {
    const user = userEvent.setup();
    const update = vi.fn(async () => ({
      agent: {
        id: "agent-1",
        namespace: "local",
        name: "review-agent",
        description: "Reviews changes",
      },
    }));
    renderSettings("agent", (handlers) => {
      handlers.updateAgent = update;
    });

    await user.click(await screen.findByRole("button", { name: "编辑" }));

    const content = await screen.findByLabelText("内容");
    expect(content).toHaveValue("**Agent instructions**");
    expect(content).toBeEnabled();
    await user.clear(content);
    await user.type(content, "# Updated agent");
    await user.click(screen.getByRole("button", { name: "保存" }));

    await waitFor(() =>
      expect(update).toHaveBeenCalledWith(
        {
          agentId: "agent-1",
          name: "review-agent",
          description: "Reviews changes",
          content: "# Updated agent",
        },
        undefined,
      ),
    );
  });

  it("warns about active runs before deleting a local Skill", async () => {
    const user = userEvent.setup();
    const workflows = createWorkflowMemory();
    const workflow = {
      id: "workflow-local",
      namespace: "local",
      name: "Review workflow",
      publishedSnapshotId: null,
      createdAt: 1n,
      updatedAt: 1n,
    };
    workflows.workflows.push({
      workflow,
      draft: {
        id: "draft-local",
        workflowId: workflow.id,
        version: "draft",
        graph: JSON.stringify({
          nodes: [
            {
              id: "reviewer",
              position: { x: 0, y: 0 },
              data: {
                kind: "agent",
                title: "Review node",
                agentConfig: {
                  skills: [{ skillId: "skill-1", enabled: true }],
                },
              },
            },
          ],
          edges: [],
        }),
        createdAt: 1n,
        updatedAt: 1n,
      },
      published: [],
    });
    renderSettings("skill", (handlers) => {
      Object.assign(handlers, workflowHandlers(workflows));
      handlers.getWorkflowAssetImpact = async (request) => ({
        runs: request.skillIds.includes("skill-1")
          ? [{ runId: "run-1", name: "Review task", nodeTitles: ["Reviewer"] }]
          : [],
        unreadable: 0,
      });
    });
    await user.click(await screen.findByRole("button", { name: "删除" }));
    const dialog = await screen.findByRole("alertdialog", {
      name: "删除“review-skill”？",
    });
    expect(
      await within(dialog).findByText("Review task · Reviewer"),
    ).toBeVisible();
    expect(within(dialog).getByText("Review workflow")).toBeVisible();
    expect(within(dialog).getByText(/Review node/)).toBeVisible();
    expect(within(dialog).getByRole("button", { name: "删除" })).toBeEnabled();
  });

  it("labels every Skill with its origin and opens a plugin Skill's plugin from the tag", async () => {
    const user = userEvent.setup();
    const marketPluginId = "marketplace.22222222/review-pack";
    const localPluginId = "local/lint-pack";
    const onOpenPlugin = vi.fn();
    renderSettings(
      "skill",
      (handlers) => {
        handlers.listSkills = async () => ({
          skills: [
            {
              id: "skill-1",
              namespace: "local",
              name: "mine",
              description: "Mine",
              source: { kind: "local" },
              availability: "available",
            },
            {
              id: `plugin:${marketPluginId}:review`,
              namespace: marketPluginId,
              name: "review",
              description: "Reviews changes",
              source: {
                kind: "plugin",
                pluginId: marketPluginId,
                origin: {
                  kind: "marketplace",
                  sourceUrl: "https://github.com/obsismc/marketplace",
                  label: "obsismc/marketplace",
                },
              },
              availability: "available",
            },
            {
              id: `plugin:${localPluginId}:lint`,
              namespace: localPluginId,
              name: "lint",
              description: "Lints changes",
              source: {
                kind: "plugin",
                pluginId: localPluginId,
                origin: { kind: "local_archive" },
              },
              availability: "available",
            },
          ],
          storageRootReachable: true,
        });
        handlers.listInstalledPlugins = async () => ({
          plugins: [
            {
              id: localPluginId,
              namespace: "local",
              name: "lint-pack",
              displayName: "Lint Pack",
              version: "1.0.0",
              description: "Lints",
              homepage: null,
              license: null,
              origin: { kind: "local_archive" },
              kind: "skill",
              logo: null,
              installationValidity: { validity: "valid" },
              configuration: { state: "not_declared" },
              runtime: "stopped",
            },
          ],
        });
      },
      onOpenPlugin,
    );

    const items = await screen.findAllByRole("listitem");
    expect(
      items.map(
        (item) => item.querySelector("[data-slot=origin-tag]")?.textContent,
      ),
    ).toEqual([
      "用户",
      "review-pack · obsismc/marketplace",
      "Lint Pack · 本地包",
    ]);
    // The digest-suffixed namespace is identity only and never reaches the page.
    expect(screen.queryByText(/22222222/)).toBeNull();

    await user.hover(within(items[0]!).getByText("用户"));
    expect(await screen.findByRole("tooltip")).toHaveTextContent(
      "你新建或导入的技能，可以编辑和删除",
    );
    await user.unhover(within(items[0]!).getByText("用户"));

    const localTag = within(items[2]!).getByRole("button", {
      name: "Lint Pack · 本地包 · 查看来源插件详情",
    });
    await user.hover(localTag);
    await waitFor(() =>
      expect(screen.getByRole("tooltip")).toHaveTextContent(
        "本地导入的插件包「Lint Pack」，只读，卸载插件后移除",
      ),
    );

    await user.click(
      within(items[1]!).getByRole("button", {
        name: "review-pack · obsismc/marketplace · 查看来源插件详情",
      }),
    );
    expect(onOpenPlugin).toHaveBeenCalledWith(marketPluginId);
  });

  it("uninstalls a source plugin after warning that all of its Skills are deleted", async () => {
    const user = userEvent.setup();
    const pluginId = "official/review-pack";
    const uninstallPlugin = vi.fn(async () => ({ pluginId }));
    renderSettings("skill", (handlers) => {
      handlers.listSkills = async () => ({
        skills: [
          {
            id: `plugin:${pluginId}:review`,
            namespace: pluginId,
            name: "review",
            description: "Reviews changes",
            source: {
              kind: "plugin",
              pluginId,
              origin: { kind: "official" },
            },
            availability: "available",
          },
        ],
        storageRootReachable: true,
      });
      handlers.listInstalledPlugins = async () => ({ plugins: [] });
      handlers.listAvailablePlugins = async () => ({
        updatedAt: 0n,
        plugins: [],
        failedSources: [],
      });
      handlers.uninstallPlugin = uninstallPlugin;
    });

    const deleteButton = await screen.findByRole("button", {
      name: "删除该插件引入的所有 Skill",
    });
    await user.hover(deleteButton);
    expect(await screen.findByText("删除该插件引入的所有 Skill")).toBeVisible();
    await user.click(deleteButton);

    const dialog = await screen.findByRole("alertdialog", {
      name: `卸载“${pluginId}”？`,
    });
    expect(dialog).toHaveTextContent(
      "这会卸载该插件，并删除它引入的所有 Skill。此操作无法撤销。",
    );
    await user.click(
      within(dialog).getByRole("button", { name: "卸载并删除 Skills" }),
    );

    await waitFor(() =>
      expect(uninstallPlugin).toHaveBeenCalledWith(
        {
          pluginId,
          dataDisposition: "delete",
          hookExecutionAcknowledged: false,
        },
        undefined,
      ),
    );
  });

  it("names workflows that depend on a plugin Skill before uninstalling from Skills settings", async () => {
    const user = userEvent.setup();
    const pluginId = "official/release-pack";
    let releaseWorkflow: (() => void) | undefined;
    const workflows = createWorkflowMemory();
    workflows.workflows.push({
      workflow: {
        id: "workflow-1",
        namespace: "local",
        name: "发布流程",
        publishedSnapshotId: null,
        createdAt: 1n,
        updatedAt: 2n,
      },
      draft: {
        id: "workflow-1-draft",
        workflowId: "workflow-1",
        version: "draft",
        graph: JSON.stringify({
          viewport: { x: 0, y: 0, zoom: 1 },
          nodes: [
            {
              id: "agent-1",
              type: "workflow",
              position: { x: 0, y: 0 },
              data: {
                kind: "agent",
                title: "编写发布说明",
                agentConfig: {
                  skills: [{ skillId: "release-notes", enabled: true }],
                  mcps: [],
                },
              },
            },
          ],
          edges: [],
          annotations: [],
          globalVariables: [],
        }),
        createdAt: 1n,
        updatedAt: 2n,
      },
      published: [],
    });

    renderSettings("skill", (handlers) => {
      Object.assign(handlers, workflowHandlers(workflows));
      const originalGetWorkflow = handlers.getWorkflow!;
      vi.spyOn(handlers, "getWorkflow").mockImplementation(
        (req) =>
          new Promise((resolve) => {
            releaseWorkflow = () => {
              void Promise.resolve(originalGetWorkflow(req)).then(resolve);
            };
          }),
      );
      handlers.listSkills = async () => ({
        skills: [
          {
            id: `plugin:${pluginId}:release-notes`,
            namespace: pluginId,
            name: "release-notes",
            description: "Writes release notes",
            source: {
              kind: "plugin",
              pluginId,
              origin: { kind: "official" },
            },
            availability: "available",
          },
        ],
        storageRootReachable: true,
      });
      handlers.listInstalledPlugins = async () => ({
        plugins: [
          {
            id: pluginId,
            namespace: "official",
            name: "release-pack",
            displayName: "Release Pack",
            version: "1.0.0",
            description: "Release skills",
            homepage: null,
            license: null,
            origin: { kind: "official" },
            kind: "skill",
            logo: null,
            installationValidity: { validity: "valid" },
            configuration: { state: "not_declared" },
            runtime: "stopped",
          },
        ],
      });
      handlers.listAvailablePlugins = async () => ({
        updatedAt: 0n,
        plugins: [],
        failedSources: [],
      });
    });

    await user.click(
      await screen.findByRole("button", { name: "删除该插件引入的所有 Skill" }),
    );

    const dialog = await screen.findByRole("alertdialog", {
      name: `卸载“${pluginId}”？`,
    });
    expect(
      await within(dialog).findByText(/正在检查引用待移除资产的工作流/),
    ).toBeVisible();
    expect(
      within(dialog).getByRole("button", { name: "卸载并删除 Skills" }),
    ).toBeDisabled();

    await act(async () => {
      releaseWorkflow?.();
      await Promise.resolve();
    });

    expect(
      await within(dialog).findByText(/1 个工作流依赖待移除资产/),
    ).toBeVisible();
    expect(within(dialog).getByText("发布流程")).toBeVisible();
    expect(within(dialog).getByText(/用于：编写发布说明/)).toBeVisible();
    expect(
      within(dialog).getByRole("button", { name: "卸载并删除 Skills" }),
    ).toBeEnabled();
  });

  it("loads and clears editable Skill content", async () => {
    const user = userEvent.setup();
    const update = vi.fn(async () => ({
      skill: {
        id: "skill-1",
        namespace: "local",
        name: "review-skill",
        description: "Reviews changes",
        source: { kind: "local" } as const,
        availability: "available" as const,
      },
    }));
    renderSettings("skill", (handlers) => {
      handlers.updateSkill = update;
    });

    const importButton = await screen.findByRole("button", {
      name: "导入 Skill",
    });
    const newButton = screen.getByRole("button", { name: "新建 Skill" });
    const skillList = screen.getByRole("list", { name: "Skills" });
    expect(importButton).toHaveClass("border");
    expect(newButton).toHaveClass("border");
    expect(skillList).toHaveClass(
      "grid-cols-[repeat(auto-fill,minmax(min(100%,18rem),1fr))]",
    );
    expect(await within(skillList).findAllByRole("listitem")).toHaveLength(1);

    await user.click(await screen.findByRole("button", { name: "编辑" }));
    const content = await screen.findByLabelText("内容");
    expect(content).toHaveValue("## Skill instructions");
    await user.clear(content);
    await user.click(screen.getByRole("button", { name: "保存" }));

    await waitFor(() =>
      expect(update).toHaveBeenCalledWith(
        {
          skillId: "skill-1",
          name: "review-skill",
          description: "Reviews changes",
          content: "",
        },
        undefined,
      ),
    );
  });

  it.each([
    [
      "agent",
      "新建 Role",
      "标题",
      "new-role",
      "Role description",
      "# Role body",
    ],
    [
      "skill",
      "新建 Skill",
      "名称",
      "new-skill",
      "Skill description",
      "# Skill body",
    ],
  ] as const)(
    "creates %s content from the shared editor",
    async (kind, buttonName, nameLabel, name, description, content) => {
      const user = userEvent.setup();
      const createAgent = vi.fn(
        async (request: {
          name: string;
          description: string;
          content?: string;
        }) => ({
          agent: {
            id: "agent-new",
            namespace: "local",
            name: request.name,
            description: request.description,
          },
        }),
      );
      const createSkill = vi.fn(
        async (request: {
          name: string;
          description: string;
          content?: string;
        }) => ({
          skill: {
            id: "skill-new",
            namespace: "local",
            name: request.name,
            description: request.description,
            source: { kind: "local" } as const,
            availability: "available" as const,
          },
        }),
      );
      const create = kind === "agent" ? createAgent : createSkill;
      renderSettings(kind, (handlers) => {
        if (kind === "agent") handlers.createAgent = createAgent;
        else handlers.createSkill = createSkill;
      });

      await user.click(await screen.findByRole("button", { name: buttonName }));
      await user.type(screen.getByLabelText(nameLabel), name);
      await user.type(screen.getByLabelText("描述"), description);
      const contentInput = screen.getByLabelText("内容");
      expect(contentInput).toHaveValue("");
      await user.type(contentInput, content);
      await user.click(screen.getByRole("button", { name: "保存" }));

      await waitFor(() =>
        expect(create).toHaveBeenCalledWith(
          { name, description, content },
          undefined,
        ),
      );
    },
  );

  it("shows the Role name conflict returned by the backend", async () => {
    const user = userEvent.setup();
    renderSettings("agent", (handlers) => {
      handlers.createAgent = async () => {
        throw new RemoteContractError(
          {
            code: "agent_name_conflict",
            params: {},
            requestId: "550e8400-e29b-41d4-a716-446655440000",
          },
          null,
        );
      };
    });

    await user.click(await screen.findByRole("button", { name: "新建 Role" }));
    await user.type(screen.getByLabelText("标题"), "review-agent");
    await user.type(screen.getByLabelText("描述"), "Duplicate");
    await user.click(screen.getByRole("button", { name: "保存" }));

    expect(await screen.findByText("已存在同名 Role。")).toBeInTheDocument();
  });

  it("blocks saving while Agent content is loading or failed", async () => {
    const user = userEvent.setup();
    let rejectLoad: ((reason?: unknown) => void) | undefined;
    renderSettings("agent", (handlers) => {
      handlers.getAgent = () =>
        new Promise((_resolve, reject) => {
          rejectLoad = reject;
        });
    });

    await user.click(await screen.findByRole("button", { name: "编辑" }));
    const save = screen.getByRole("button", { name: "保存" });
    expect(screen.getByLabelText("内容")).toBeDisabled();
    expect(save).toBeDisabled();
    rejectLoad?.(new Error("load failed"));
    expect(await screen.findByText("无法加载内容。")).toBeInTheDocument();
    expect(save).toBeDisabled();
  });

  it("offers delete or re-upload when a skill package is unavailable", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.skills = [
      {
        id: "skill-1",
        name: "review-skill",
        namespace: "local",
        description: "Reviews changes",
        source: { kind: "local" } as const,
        availability: "unavailable",
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const client = createTestClient(clientHandlers);
    clientHandlers.getSkill = async ({ skillId }) => ({
      skill: {
        ...state.skills.find((skill) => skill.id === skillId)!,
        content: "",
      },
    });
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <SkillsSettings />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    expect(await screen.findByText("不可用")).toBeInTheDocument();
    expect(
      screen.getByText("1 个技能的本地文件已丢失，请删除或重新上传。"),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "处理" }));
    expect(
      await screen.findByText("“review-skill”的技能包已丢失"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "这个技能还在列表里，但本地文件找不到了。请删除，或重新上传同名技能包。",
      ),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "重新上传" }));
    const importDialog = await screen.findByRole("dialog");
    expect(importDialog).toHaveTextContent("导入技能");
    expect(importDialog).toHaveTextContent(
      "请导入名为“review-skill”的技能包以恢复。",
    );
  });

  it("marks unavailable plugin skills and guides users to reinstall or uninstall the source plugin", async () => {
    const user = userEvent.setup();
    const pluginId = "official/review-pack";
    const onOpenPlugin = vi.fn();
    renderSettings(
      "skill",
      (handlers) => {
        handlers.listSkills = async () => ({
          skills: [
            {
              id: `plugin:${pluginId}:missing-review`,
              namespace: pluginId,
              name: "missing-review",
              description: "Lost plugin skill",
              source: {
                kind: "plugin",
                pluginId,
                origin: { kind: "official" },
              },
              availability: "unavailable",
            },
            {
              id: `plugin:${pluginId}:healthy-review`,
              namespace: pluginId,
              name: "healthy-review",
              description: "Healthy plugin skill",
              source: {
                kind: "plugin",
                pluginId,
                origin: { kind: "official" },
              },
              availability: "available",
            },
          ],
          storageRootReachable: true,
        });
        handlers.listInstalledPlugins = async () => ({
          plugins: [
            {
              id: pluginId,
              namespace: "official",
              name: "review-pack",
              displayName: "Review Pack",
              version: "1.0.0",
              description: "Review skills",
              homepage: null,
              license: null,
              origin: { kind: "official" },
              kind: "skill",
              logo: null,
              installationValidity: { validity: "valid" },
              configuration: { state: "not_declared" },
              runtime: "stopped",
            },
          ],
        });
        handlers.listAvailablePlugins = async () => ({
          updatedAt: 0n,
          plugins: [],
          failedSources: [],
        });
      },
      onOpenPlugin,
    );

    const missingRow = (
      await screen.findByText("missing-review")
    ).closest<HTMLElement>('[role="listitem"]')!;
    const healthyRow = screen
      .getByText("healthy-review")
      .closest<HTMLElement>('[role="listitem"]')!;

    expect(within(missingRow).getByText("不可用")).toBeInTheDocument();
    expect(within(healthyRow).queryByText("不可用")).not.toBeInTheDocument();
    expect(
      screen.getByText("1 个插件技能的文件已丢失，请重装或卸载来源插件。"),
    ).toBeInTheDocument();
    expect(screen.queryByText(/本地文件已丢失/)).not.toBeInTheDocument();

    await user.click(within(missingRow).getByRole("button", { name: "处理" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent("“missing-review”的技能包已丢失");
    expect(dialog).toHaveTextContent(
      "这个插件技能还在列表里，但来源插件“Review Pack”的文件找不到了。请重装来源插件以恢复，或卸载该插件以清理残留技能。",
    );
    expect(
      within(dialog).queryByRole("button", { name: "重新上传" }),
    ).not.toBeInTheDocument();

    await user.click(
      within(dialog).getByRole("button", { name: "查看来源插件" }),
    );
    expect(onOpenPlugin).toHaveBeenCalledWith(pluginId);
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );

    await user.click(missingRow);
    const reopenedDialog = await screen.findByRole("dialog");
    await user.click(
      within(reopenedDialog).getByRole("button", { name: "卸载来源插件" }),
    );
    expect(
      await screen.findByRole("alertdialog", {
        name: `卸载“${pluginId}”？`,
      }),
    ).toBeInTheDocument();
  });

  it("shows a combined unavailable banner when both local and plugin skills are missing", async () => {
    const pluginId = "official/review-pack";
    renderSettings("skill", (handlers) => {
      handlers.listSkills = async () => ({
        skills: [
          {
            id: "skill-local-missing",
            namespace: "local",
            name: "local-missing",
            description: "Lost local skill",
            source: { kind: "local" },
            availability: "unavailable",
          },
          {
            id: `plugin:${pluginId}:plugin-missing`,
            namespace: pluginId,
            name: "plugin-missing",
            description: "Lost plugin skill",
            source: {
              kind: "plugin",
              pluginId,
              origin: { kind: "official" },
            },
            availability: "unavailable",
          },
        ],
        storageRootReachable: true,
      });
      handlers.listInstalledPlugins = async () => ({ plugins: [] });
    });

    const localRow = (
      await screen.findByText("local-missing")
    ).closest<HTMLElement>('[role="listitem"]')!;
    const pluginRow = screen
      .getByText("plugin-missing")
      .closest<HTMLElement>('[role="listitem"]')!;

    expect(within(localRow).getByText("不可用")).toBeInTheDocument();
    expect(within(pluginRow).getByText("不可用")).toBeInTheDocument();
    expect(
      screen.getByText(
        "1 个本地技能与 1 个插件技能的文件已丢失，请分别删除或重新上传本地技能，并重装或卸载来源插件。",
      ),
    ).toBeInTheDocument();
  });

  it("offers retry instead of the unavailable flow when a skill package cannot be read", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.skills = [
      {
        id: "skill-1",
        name: "locked-skill",
        namespace: "local",
        description: "Locked package",
        source: { kind: "local" } as const,
        availability: "unknown",
      },
      {
        id: "skill-2",
        name: "kept-skill",
        namespace: "local",
        description: "Readable package",
        source: { kind: "local" } as const,
        availability: "available",
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const listSkills = vi.fn(async () => ({
      skills: [...state.skills],
      storageRootReachable: true,
    }));
    clientHandlers.listSkills = listSkills;
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <SkillsSettings />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const lockedRow = (
      await screen.findByText("locked-skill")
    ).closest<HTMLElement>('[role="listitem"]')!;
    expect(within(lockedRow).getByText("读取失败")).toBeInTheDocument();
    expect(
      screen.getByText("1 个技能的技能包读取失败，请检查磁盘或权限后重试。"),
    ).toBeInTheDocument();
    // A read failure is not a deletion: no unavailable badge, banner, or recovery flow.
    expect(screen.queryByText("不可用")).not.toBeInTheDocument();
    expect(screen.queryByText(/本地文件已丢失/)).not.toBeInTheDocument();
    expect(
      within(lockedRow).queryByRole("button", { name: "编辑" }),
    ).not.toBeInTheDocument();
    expect(
      within(lockedRow).queryByRole("button", { name: "处理" }),
    ).not.toBeInTheDocument();
    await user.click(lockedRow);
    expect(screen.queryByText(/技能包已丢失/)).not.toBeInTheDocument();

    // Retry re-reads availability through the production list operation.
    const callsBeforeRetry = listSkills.mock.calls.length;
    await user.click(within(lockedRow).getByRole("button", { name: "重试" }));
    await waitFor(() =>
      expect(listSkills.mock.calls.length).toBeGreaterThan(callsBeforeRetry),
    );
  });

  it("keeps the banner retry when the skill list refetch fails after retrying a read failure", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.skills = [
      {
        id: "skill-1",
        name: "locked-skill",
        namespace: "local",
        description: "Locked package",
        source: { kind: "local" } as const,
        availability: "unknown",
      },
      {
        id: "skill-2",
        name: "kept-skill",
        namespace: "local",
        description: "Readable package",
        source: { kind: "local" } as const,
        availability: "available",
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    let failList = false;
    const listSkills = vi.fn(async () => {
      if (failList) throw new Error("list failed");
      return { skills: [...state.skills], storageRootReachable: true };
    });
    clientHandlers.listSkills = listSkills;
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <SkillsSettings />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const lockedRow = (
      await screen.findByText("locked-skill")
    ).closest<HTMLElement>('[role="listitem"]')!;
    failList = true;
    const callsBeforeRetry = listSkills.mock.calls.length;
    await user.click(within(lockedRow).getByRole("button", { name: "重试" }));
    await waitFor(() =>
      expect(screen.queryByText("locked-skill")).not.toBeInTheDocument(),
    );
    expect(listSkills.mock.calls.length).toBeGreaterThan(callsBeforeRetry);
    expect(screen.getByText("无法加载技能。")).toBeInTheDocument();
    expect(
      screen.getByText("1 个技能的技能包读取失败，请检查磁盘或权限后重试。"),
    ).toBeInTheDocument();
    // The failed list hides rows and their inline actions, but the banner keeps retry reachable.
    expect(screen.queryAllByRole("listitem")).toHaveLength(0);
    expect(screen.queryByText("kept-skill")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "编辑" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "删除" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "处理" }),
    ).not.toBeInTheDocument();
    const bannerRetry = screen.getByRole("button", { name: "重试" });
    expect(bannerRetry).toBeEnabled();

    // The banner retry recovers the list without reopening the pane.
    failList = false;
    await user.click(bannerRetry);
    expect(await screen.findByText("locked-skill")).toBeInTheDocument();
    expect(screen.getByText("kept-skill")).toBeInTheDocument();
  });

  it("shows a storage root hint instead of per-package read failures when the root is unreachable", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.skills = [
      {
        id: "skill-1",
        name: "locked-skill",
        namespace: "local",
        description: "Locked package",
        source: { kind: "local" } as const,
        availability: "unknown",
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    const listSkills = vi.fn(async () => ({
      skills: [...state.skills],
      storageRootReachable: false,
    }));
    clientHandlers.listSkills = listSkills;
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <SkillsSettings />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const lockedRow = (
      await screen.findByText("locked-skill")
    ).closest<HTMLElement>('[role="listitem"]')!;
    expect(within(lockedRow).getByText("读取失败")).toBeInTheDocument();
    expect(
      screen.getByText("无法访问技能存储目录，请检查磁盘连接或权限后重试。"),
    ).toBeInTheDocument();
    // The local row's read failure is attributed to the root, not an individual package.
    expect(
      screen.queryByText("1 个技能的技能包读取失败，请检查磁盘或权限后重试。"),
    ).not.toBeInTheDocument();

    const callsBeforeRetry = listSkills.mock.calls.length;
    await user.click(within(lockedRow).getByRole("button", { name: "重试" }));
    await waitFor(() =>
      expect(listSkills.mock.calls.length).toBeGreaterThan(callsBeforeRetry),
    );
  });

  it("keeps the storage root banner retry when the skill list refetch fails", async () => {
    const user = userEvent.setup();
    const state = createFixtureState();
    state.skills = [
      {
        id: "skill-1",
        name: "locked-skill",
        namespace: "local",
        description: "Locked package",
        source: { kind: "local" } as const,
        availability: "unknown",
      },
    ];
    const clientHandlers: TestHandlers = createFixtureHandlers(state);
    let failList = false;
    const listSkills = vi.fn(async () => {
      if (failList) throw new Error("list failed");
      return { skills: [...state.skills], storageRootReachable: false };
    });
    clientHandlers.listSkills = listSkills;
    const client = createTestClient(clientHandlers);
    const Wrapper = createHookWrapper(
      client,
      createTestQueryClient(),
      createChatStore(client.session),
    );
    render(
      <Wrapper>
        <AppI18nProvider>
          <PlatformProvider adapter={createStubPlatform()}>
            <TooltipProvider>
              <SkillsSettings />
            </TooltipProvider>
          </PlatformProvider>
        </AppI18nProvider>
      </Wrapper>,
    );

    const lockedRow = (
      await screen.findByText("locked-skill")
    ).closest<HTMLElement>('[role="listitem"]')!;
    failList = true;
    const callsBeforeRetry = listSkills.mock.calls.length;
    await user.click(within(lockedRow).getByRole("button", { name: "重试" }));
    await waitFor(() =>
      expect(screen.queryByText("locked-skill")).not.toBeInTheDocument(),
    );
    expect(listSkills.mock.calls.length).toBeGreaterThan(callsBeforeRetry);
    expect(
      screen.getByText("无法访问技能存储目录，请检查磁盘连接或权限后重试。"),
    ).toBeInTheDocument();
    expect(screen.queryAllByRole("listitem")).toHaveLength(0);
    const bannerRetry = screen.getByRole("button", { name: "重试" });
    expect(bannerRetry).toBeEnabled();

    failList = false;
    await user.click(bannerRetry);
    expect(await screen.findByText("locked-skill")).toBeInTheDocument();
  });

  it("imports one Agent Markdown file with an overwrite decision", async () => {
    const user = userEvent.setup();
    const markdown =
      "---\nname: review-agent\ndescription: Imported review agent\n---\nReview carefully.";
    const prepare = vi.fn(async () => ({
      candidate: {
        name: "review-agent",
        description: "Imported review agent",
        status: "conflict" as const,
        existingAgent: {
          agentId: "agent-1",
          updatedAt: 42,
          description: "Existing agent",
        },
      },
    }));
    const commit = vi.fn(async () => ({
      status: "overwritten" as const,
      agent: {
        id: "agent-1",
        namespace: "local",
        name: "review-agent",
        description: "Imported review agent",
      },
    }));
    renderSettings("agent", (handlers) => {
      handlers.prepareAgentImport = prepare;
      handlers.commitAgentImport = commit;
    });

    const importButton = await screen.findByRole("button", {
      name: "导入 Role",
    });
    expect(importButton).toHaveClass("border");
    await user.click(importButton);

    const dialog = await screen.findByRole("dialog");
    const input = dialog.querySelector<HTMLInputElement>('input[type="file"]');
    expect(input).not.toBeNull();
    expect(input).toHaveAttribute("accept", ".md,text/markdown");
    expect(input).not.toHaveAttribute("multiple");
    const file = new File([markdown], "review-agent.md", {
      type: "text/markdown",
    });
    Object.defineProperty(file, "text", { value: async () => markdown });
    await user.upload(input!, file);

    expect(
      await within(dialog).findByText("Imported review agent"),
    ).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "覆盖" }));
    await user.click(within(dialog).getByRole("button", { name: "确认导入" }));

    await waitFor(() =>
      expect(commit).toHaveBeenCalledWith(
        {
          content: markdown,
          decision: "overwrite",
          expectedAgentId: "agent-1",
          expectedUpdatedAt: 42,
        },
        undefined,
      ),
    );
    expect(prepare).toHaveBeenCalledWith({ content: markdown }, undefined);
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
  });

  it("refreshes an Agent conflict when commit reports stale state", async () => {
    const user = userEvent.setup();
    const markdown =
      "---\nname: review-agent\ndescription: Imported review agent\n---\nReview carefully.";
    const prepare = vi
      .fn()
      .mockResolvedValueOnce({
        candidate: {
          name: "review-agent",
          description: "Imported review agent",
          status: "conflict",
          existingAgent: {
            agentId: "agent-1",
            updatedAt: 42,
            description: "Old description",
          },
        },
      })
      .mockResolvedValueOnce({
        candidate: {
          name: "review-agent",
          description: "Imported review agent",
          status: "conflict",
          existingAgent: {
            agentId: "agent-1",
            updatedAt: 43,
            description: "Changed description",
          },
        },
      });
    renderSettings("agent", (handlers) => {
      handlers.prepareAgentImport = prepare;
      handlers.commitAgentImport = async () => ({
        status: "stale_conflict",
        agent: null,
      });
    });

    await user.click(await screen.findByRole("button", { name: "导入 Role" }));
    const dialog = await screen.findByRole("dialog");
    const input = dialog.querySelector<HTMLInputElement>('input[type="file"]')!;
    const file = new File([markdown], "review-agent.md", {
      type: "text/markdown",
    });
    Object.defineProperty(file, "text", { value: async () => markdown });
    await user.upload(input, file);
    await user.click(
      await within(dialog).findByRole("button", { name: "覆盖" }),
    );
    await user.click(within(dialog).getByRole("button", { name: "确认导入" }));

    expect(
      await within(dialog).findByText(
        "目标 Agent 已发生变化，请重新确认处理方式。",
      ),
    ).toBeInTheDocument();
    expect(
      await within(dialog).findByText("现有描述：Changed description"),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByRole("button", { name: "确认导入" }),
    ).toBeDisabled();
    expect(prepare).toHaveBeenCalledTimes(2);
  });

  it("shows a localized reason when a skill import candidate is invalid", () => {
    renderSkillImportDialog({
      sessionId: "import-1",
      status: "prepared",
      createdAt: 1n,
      candidates: [
        {
          candidateId: "candidate-1",
          name: "",
          description: "",
          sourcePath: "broken/SKILL.md",
          fileCount: 1,
          totalSize: 12n,
          status: "invalid",
          errorCode: "name_missing",
          pluginMatches: [],
          existingSkill: null,
        },
      ],
      progress: { total: 0, processed: 0, results: [] },
    });

    expect(screen.getByText("无效")).toBeInTheDocument();
    expect(screen.getByText("SKILL.md 缺少名称。")).toBeInTheDocument();
  });

  it("shows a read failure when an existing same-name package is unreadable", () => {
    renderSkillImportDialog({
      sessionId: "import-1",
      status: "prepared",
      createdAt: 1n,
      candidates: [
        {
          candidateId: "candidate-1",
          name: "review",
          description: "New review",
          sourcePath: "review/SKILL.md",
          fileCount: 1,
          totalSize: 12n,
          status: "unreadable",
          errorCode: "existing_package_unreadable",
          pluginMatches: [],
          existingSkill: null,
        },
        {
          candidateId: "candidate-2",
          name: "alpha",
          description: "Alpha skill",
          sourcePath: "alpha/SKILL.md",
          fileCount: 1,
          totalSize: 12n,
          status: "ready",
          errorCode: null,
          pluginMatches: [],
          existingSkill: null,
        },
      ],
      progress: { total: 0, processed: 0, results: [] },
    });

    expect(screen.getByText("读取失败")).toBeInTheDocument();
    expect(
      screen.getByText("同名技能包无法读取，恢复可读后再试。"),
    ).toBeInTheDocument();
    expect(screen.getByText("待导入")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "确认导入" })).toBeEnabled();
  });

  it("lists same-name plugin names without a skip recommendation for an unreadable candidate", () => {
    renderSkillImportDialog({
      sessionId: "import-1",
      status: "prepared",
      createdAt: 1n,
      candidates: [
        {
          candidateId: "candidate-1",
          name: "review",
          description: "New review",
          sourcePath: "review/SKILL.md",
          fileCount: 1,
          totalSize: 12n,
          status: "unreadable",
          errorCode: "existing_package_unreadable",
          pluginMatches: [
            { pluginId: "official/matching", contentMatches: true },
          ],
          existingSkill: null,
        },
      ],
      progress: { total: 0, processed: 0, results: [] },
    });

    expect(screen.getByText("读取失败")).toBeInTheDocument();
    expect(
      screen.getByText("同名技能包无法读取，恢复可读后再试。"),
    ).toBeInTheDocument();
    expect(screen.getByText("同时与插件 matching 同名。")).toBeInTheDocument();
    expect(screen.queryByText(/推荐跳过/)).not.toBeInTheDocument();
    expect(screen.queryByText(/推荐继续使用插件版/)).not.toBeInTheDocument();
  });

  it("shows a localized reason when a skill import result fails", () => {
    renderSkillImportDialog({
      sessionId: "import-1",
      status: "completed",
      createdAt: 1n,
      candidates: [
        {
          candidateId: "candidate-1",
          name: "review",
          description: "Reviews changes",
          sourcePath: "review/SKILL.md",
          fileCount: 1,
          totalSize: 12n,
          status: "ready",
          errorCode: null,
          pluginMatches: [],
          existingSkill: null,
        },
      ],
      progress: {
        total: 1,
        processed: 1,
        results: [
          {
            candidateId: "candidate-1",
            name: "review",
            status: "failed",
            errorCode: "skill_storage_error",
          },
        ],
      },
    });

    expect(screen.getByText("导入失败")).toBeInTheDocument();
    expect(screen.queryByText("待导入")).not.toBeInTheDocument();
    expect(screen.queryByText(/正在处理/)).not.toBeInTheDocument();
    expect(screen.getByText("无法写入技能文件。")).toBeInTheDocument();
    expect(screen.getByText("1 个技能导入失败。")).toBeInTheDocument();
  });

  it("shows localized importing copy while a skill import is committing", async () => {
    renderSkillImportDialog({
      sessionId: "import-1",
      status: "committing",
      createdAt: 1n,
      candidates: [
        {
          candidateId: "candidate-1",
          name: "review",
          description: "Reviews changes",
          sourcePath: "review/SKILL.md",
          fileCount: 1,
          totalSize: 12n,
          status: "ready",
          errorCode: null,
          pluginMatches: [],
          existingSkill: null,
        },
      ],
      progress: { total: 1, processed: 0, results: [] },
    });

    expect(await screen.findByText("导入中")).toBeInTheDocument();
    expect(screen.getByText("导入中… 0 / 1")).toBeInTheDocument();
    expect(screen.queryByText("待导入")).not.toBeInTheDocument();
    expect(screen.queryByText("committing")).not.toBeInTheDocument();
  });

  it("shows the no-importable-candidates copy instead of 0 / 0 while an invalid-only batch commits", async () => {
    renderSkillImportDialog({
      sessionId: "import-1",
      status: "committing",
      createdAt: 1n,
      candidates: [
        {
          candidateId: "candidate-1",
          name: "",
          description: "",
          sourcePath: "broken/SKILL.md",
          fileCount: 1,
          totalSize: 12n,
          status: "invalid",
          errorCode: "name_missing",
          pluginMatches: [],
          existingSkill: null,
        },
      ],
      progress: { total: 0, processed: 0, results: [] },
    });

    expect(await screen.findByText("导入中")).toBeInTheDocument();
    expect(screen.getByText("没有可导入的候选。")).toBeInTheDocument();
    expect(screen.queryByText("0 / 0")).not.toBeInTheDocument();
  });

  it("shows English import failure copy when the UI language is English", async () => {
    await act(async () => {
      await appI18n.changeLanguage("en-US");
    });
    try {
      renderSkillImportDialog({
        sessionId: "import-1",
        status: "completed",
        createdAt: 1n,
        candidates: [
          {
            candidateId: "candidate-1",
            name: "review",
            description: "Reviews changes",
            sourcePath: "review/SKILL.md",
            fileCount: 1,
            totalSize: 12n,
            status: "ready",
            errorCode: null,
            pluginMatches: [],
            existingSkill: null,
          },
        ],
        progress: {
          total: 1,
          processed: 1,
          results: [
            {
              candidateId: "candidate-1",
              name: "review",
              status: "failed",
              errorCode: "skill_storage_error",
            },
          ],
        },
      });

      expect(screen.getByText("Import failed")).toBeInTheDocument();
      expect(
        screen.getByText("The skill files could not be written."),
      ).toBeInTheDocument();
      expect(
        screen.getByText("1 skill(s) failed to import."),
      ).toBeInTheDocument();
      expect(screen.queryByText("导入失败")).not.toBeInTheDocument();
      expect(screen.queryByText("无法写入技能文件。")).not.toBeInTheDocument();
    } finally {
      await act(async () => {
        await appI18n.changeLanguage("zh-CN");
      });
    }
  });

  it("applies one bulk decision to every conflict and nothing else", async () => {
    const user = userEvent.setup();
    const { commitRequests } = renderSkillImportDialog(
      skillImportSession(["conflict", "ready", "conflict", "invalid"]),
    );
    const confirm = screen.getByRole("button", { name: "确认导入" });

    expect(screen.getByText("本地同名冲突：已处理 0 / 2")).toBeInTheDocument();
    expect(confirm).toBeDisabled();

    await user.click(screen.getByRole("button", { name: "全部跳过" }));
    await user.click(screen.getByRole("button", { name: "全部覆盖" }));
    await user.click(confirm);

    expect(commitRequests).toEqual([
      {
        sessionId: "import-1",
        decisions: [
          { candidateId: "candidate-1", decision: "overwrite" },
          { candidateId: "candidate-3", decision: "overwrite" },
        ],
      },
    ]);
    expect(await screen.findByText("导入已完成。")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "全部覆盖" }),
    ).not.toBeInTheDocument();
  });

  it("offers the bulk decisions for a picked archive", async () => {
    const user = userEvent.setup();
    const archivePath = "/downloads/team-skills.zip";
    const { prepareRequests, commitRequests } = renderSkillImportDialog(
      skillImportSession(["conflict", "conflict"]),
      { archivePath },
    );

    await user.click(screen.getByRole("button", { name: "选择压缩包" }));
    await user.click(await screen.findByRole("button", { name: "全部覆盖" }));
    await user.click(screen.getByRole("button", { name: "确认导入" }));

    expect(prepareRequests).toEqual([
      { source: { kind: "archive", path: archivePath, fileName: archivePath } },
    ]);
    expect(commitRequests).toEqual([
      {
        sessionId: "import-1",
        decisions: [
          { candidateId: "candidate-1", decision: "overwrite" },
          { candidateId: "candidate-2", decision: "overwrite" },
        ],
      },
    ]);
    expect(await screen.findByText("导入已完成。")).toBeInTheDocument();
  });

  it("keeps a single decision changed after a keyboard bulk choice", async () => {
    const user = userEvent.setup();
    const { commitRequests } = renderSkillImportDialog(
      skillImportSession(["conflict", "conflict", "conflict"]),
    );

    act(() => screen.getByRole("button", { name: "全部跳过" }).focus());
    await user.keyboard("{Enter}");
    await user.click(screen.getAllByRole("button", { name: "覆盖" })[1]);
    await user.click(screen.getByRole("button", { name: "确认导入" }));

    expect(commitRequests).toEqual([
      {
        sessionId: "import-1",
        decisions: [
          { candidateId: "candidate-1", decision: "skip" },
          { candidateId: "candidate-2", decision: "overwrite" },
          { candidateId: "candidate-3", decision: "skip" },
        ],
      },
    ]);
    expect(await screen.findByText("导入已完成。")).toBeInTheDocument();
  });

  it.each([
    { name: "a single conflict", statuses: ["conflict", "ready", "invalid"] },
    { name: "no conflict", statuses: ["ready", "ready", "invalid"] },
  ] as const)("offers no bulk decision for $name", ({ statuses }) => {
    renderSkillImportDialog(skillImportSession(statuses));

    expect(
      screen.queryByRole("button", { name: "全部跳过" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "全部覆盖" }),
    ).not.toBeInTheDocument();
    expect(screen.queryByText(/本地同名冲突/)).not.toBeInTheDocument();
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
  });

  it("marks the bulk choice that matches every single decision", async () => {
    const user = userEvent.setup();
    renderSkillImportDialog(
      skillImportSession(["conflict", "ready", "conflict"]),
    );
    const pressedStates = () =>
      ["全部跳过", "全部覆盖", "跳过", "覆盖"].map((name) =>
        screen
          .getAllByRole("button", { name })
          .map((button) => button.getAttribute("aria-pressed") === "true"),
      );
    const choose = (name: string, index: number) =>
      user.click(screen.getAllByRole("button", { name })[index]);

    expect(pressedStates()).toEqual([
      [false],
      [false],
      [false, false],
      [false, false],
    ]);

    await choose("跳过", 0);
    expect(pressedStates()).toEqual([
      [false],
      [false],
      [true, false],
      [false, false],
    ]);

    await choose("跳过", 1);
    expect(pressedStates()).toEqual([
      [true],
      [false],
      [true, true],
      [false, false],
    ]);

    await choose("全部覆盖", 0);
    expect(pressedStates()).toEqual([
      [false],
      [true],
      [false, false],
      [true, true],
    ]);

    await choose("跳过", 1);
    expect(pressedStates()).toEqual([
      [false],
      [false],
      [false, true],
      [true, false],
    ]);
  });

  it("tracks how many conflicts are decided", async () => {
    const user = userEvent.setup();
    renderSkillImportDialog(
      skillImportSession(["conflict", "ready", "conflict", "invalid"]),
    );
    const progress = screen.getByRole("progressbar");
    const confirm = screen.getByRole("button", { name: "确认导入" });

    expect(progress).toHaveAttribute("aria-valuemax", "2");
    expect(progress).toHaveAttribute("aria-valuenow", "0");

    await user.click(screen.getAllByRole("button", { name: "覆盖" })[0]);
    expect(progress).toHaveAttribute("aria-valuenow", "1");
    expect(progress).toHaveAttribute("aria-valuetext", "1 / 2");
    expect(screen.getByRole("status")).toHaveTextContent(
      "本地同名冲突：已处理 1 / 2",
    );
    expect(confirm).toBeDisabled();

    await user.click(screen.getAllByRole("button", { name: "跳过" })[1]);
    expect(progress).toHaveAttribute("aria-valuenow", "2");
    expect(progress).toHaveAttribute("aria-valuetext", "2 / 2");
    expect(screen.getByRole("status")).toHaveTextContent(
      "本地同名冲突已处理好",
    );
    expect(confirm).toBeEnabled();
  });

  it("shows a cut-off existing description in full from the keyboard", async () => {
    const description = "Reviews the changes since a fixed point. ".repeat(5);
    const session = skillImportSession(["conflict", "conflict"]);
    session.candidates[0].existingSkill!.description = description.trim();
    const fullText = `现有描述：${description.trim()}`;
    // jsdom lays nothing out, so state which element the browser would have cut off.
    const scrollWidth = vi
      .spyOn(Element.prototype, "scrollWidth", "get")
      .mockImplementation(function (this: Element) {
        return this.textContent === fullText ? 900 : 0;
      });
    try {
      const user = userEvent.setup();
      renderSkillImportDialog(session);
      const text = screen.getByText(fullText);

      await waitFor(() =>
        expect(screen.getByRole("button", { name: "全部跳过" })).toHaveFocus(),
      );
      await user.tab();
      await user.tab();

      expect(text).toHaveFocus();
      expect(await screen.findByRole("tooltip")).toHaveTextContent(fullText);
    } finally {
      scrollWidth.mockRestore();
    }
  });

  it("shows the bulk decisions in English", async () => {
    const user = userEvent.setup();
    await act(async () => {
      await appI18n.changeLanguage("en-US");
    });
    try {
      renderSkillImportDialog(skillImportSession(["conflict", "conflict"]));

      expect(
        screen.getByText("0 / 2 local conflicts resolved"),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("button", { name: "Overwrite all" }),
      ).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Skip all" }));
      expect(
        screen.getByText("All local conflicts resolved"),
      ).toBeInTheDocument();
    } finally {
      await act(async () => {
        await appI18n.changeLanguage("zh-CN");
      });
    }
  });

  it("blocks confirm when a restore import is missing the target skill", () => {
    renderSkillImportDialog(
      {
        sessionId: "import-1",
        status: "prepared",
        createdAt: 1n,
        candidates: [
          {
            candidateId: "candidate-1",
            name: "other-skill",
            description: "Something else",
            sourcePath: "other-skill/SKILL.md",
            fileCount: 1,
            totalSize: 12n,
            status: "ready",
            errorCode: null,
            pluginMatches: [],
            existingSkill: null,
          },
        ],
        progress: { total: 0, processed: 0, results: [] },
      },
      { restoreName: "web-tools-guide" },
    );

    expect(
      screen.getByText("请导入名为“web-tools-guide”的技能包以恢复。"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("导入内容里没有名为“web-tools-guide”的技能。"),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "确认导入" })).toBeDisabled();
  });

  it("blocks confirm when a restore target package is unreadable", () => {
    renderSkillImportDialog(
      {
        sessionId: "import-1",
        status: "prepared",
        createdAt: 1n,
        candidates: [
          {
            candidateId: "candidate-1",
            name: "web-tools-guide",
            description: "Web tools",
            sourcePath: "web-tools-guide/SKILL.md",
            fileCount: 1,
            totalSize: 12n,
            status: "unreadable",
            errorCode: "existing_package_unreadable",
            pluginMatches: [],
            existingSkill: null,
          },
        ],
        progress: { total: 0, processed: 0, results: [] },
      },
      { restoreName: "web-tools-guide" },
    );

    expect(
      screen.getByText("同名技能包无法读取，恢复可读后再试。"),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "确认导入" })).toBeDisabled();
  });

  it("clears restore mode after a successful import and Import another", async () => {
    const user = userEvent.setup();
    renderRestoreImportDialog({
      sessionId: "import-1",
      status: "completed",
      createdAt: 1n,
      candidates: [
        {
          candidateId: "candidate-1",
          name: "web-tools-guide",
          description: "Web tools",
          sourcePath: "SKILL.md",
          fileCount: 5,
          totalSize: 12n,
          status: "ready",
          errorCode: null,
          pluginMatches: [],
          existingSkill: null,
        },
      ],
      progress: {
        total: 1,
        processed: 1,
        results: [
          {
            candidateId: "candidate-1",
            name: "web-tools-guide",
            status: "imported",
            errorCode: null,
          },
        ],
      },
    });

    expect(await screen.findByText("导入已完成。")).toBeInTheDocument();
    expect(screen.getByText("已导入")).toBeInTheDocument();
    expect(screen.queryByText("待导入")).not.toBeInTheDocument();
    expect(screen.queryByText(/正在处理/)).not.toBeInTheDocument();
    expect(screen.queryByText(/请导入名为/)).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "继续导入" }));
    expect(
      screen.getByRole("button", { name: "选择文件夹" }),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "选择一个技能文件夹或 ZIP、.skill、.tar.gz、.tgz 压缩包。导入前会先检查所有候选项。",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(/请导入名为/)).not.toBeInTheDocument();
  });
  it("displays the matching plugin and isolates plugin bulk choices from local conflict decisions", async () => {
    const user = userEvent.setup();
    const session = skillImportSession([
      "conflict",
      "plugin_conflict",
      "plugin_conflict",
    ]);
    session.candidates[0]!.pluginMatches = [
      { pluginId: "official/local-collision", contentMatches: false },
    ];
    session.candidates[1]!.pluginMatches = [
      { pluginId: "official/different", contentMatches: false },
      { pluginId: "official/matching", contentMatches: true },
    ];
    session.candidates[2]!.pluginMatches = [
      { pluginId: "official/other", contentMatches: false },
    ];
    const { commitRequests } = renderSkillImportDialog(session);
    expect(
      screen.getByText(/插件 matching 已提供相同技能/),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/同时与插件 local-collision 同名/),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "确认导入" })).toBeDisabled();
    await user.click(
      screen.getByRole("button", { name: "插件同名项全部导入本地" }),
    );
    expect(screen.getByRole("button", { name: "确认导入" })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "覆盖" }));
    await user.click(
      screen.getAllByRole("button", { name: "另存为新名称" })[1]!,
    );
    expect(screen.getByRole("button", { name: "确认导入" })).toBeDisabled();
    await user.type(
      screen.getByRole("textbox", { name: "skill-3 的新名称" }),
      "renamed",
    );
    await user.click(screen.getByRole("button", { name: "确认导入" }));
    expect(commitRequests).toEqual([
      {
        sessionId: "import-1",
        decisions: [
          { candidateId: "candidate-1", decision: "overwrite" },
          { candidateId: "candidate-2", decision: "import_local" },
          {
            candidateId: "candidate-3",
            decision: { rename: { newName: "renamed" } },
          },
        ],
      },
    ]);
  });
  it("defaults same-name plugin conflicts to skipping even when the local conflict requires a choice", async () => {
    const user = userEvent.setup();
    const session = skillImportSession(["conflict", "plugin_conflict"]);
    session.candidates[1]!.pluginMatches = [
      { pluginId: "official/other", contentMatches: true },
    ];
    const { commitRequests } = renderSkillImportDialog(session);
    await user.click(screen.getByRole("button", { name: "跳过" }));
    await user.click(screen.getByRole("button", { name: "确认导入" }));
    expect(commitRequests[0]?.decisions).toEqual([
      { candidateId: "candidate-1", decision: "skip" },
      { candidateId: "candidate-2", decision: "skip" },
    ]);
  });
  it("checks installed Skill names during rename and displays the actual completed name", async () => {
    const user = userEvent.setup();
    const session = skillImportSession(["plugin_conflict"]);
    session.candidates[0]!.pluginMatches = [
      { pluginId: "official/other", contentMatches: false },
    ];
    const installedSkills: Skill[] = [
      {
        id: "occupied",
        namespace: "local",
        name: "existing-name",
        description: "Existing",
        source: { kind: "local" },
        availability: "available",
      },
    ];
    renderSkillImportDialog(session, { installedSkills });
    await user.click(screen.getByRole("button", { name: "另存为新名称" }));
    await user.type(
      screen.getByRole("textbox", { name: "skill-1 的新名称" }),
      "Existing-Name",
    );
    expect(screen.getByRole("button", { name: "确认导入" })).toBeDisabled();
  });
  it("uses the actual newly imported name in the completed summary", () => {
    const session = skillImportSession(["plugin_conflict"]);
    session.status = "completed";
    session.progress = {
      total: 1,
      processed: 1,
      results: [
        {
          candidateId: "candidate-1",
          name: "renamed-skill",
          status: "imported",
          errorCode: null,
        },
      ],
    };
    renderSkillImportDialog(session);
    expect(screen.getByText("renamed-skill")).toBeInTheDocument();
    expect(
      screen.queryByText("skill-1", { exact: true }),
    ).not.toBeInTheDocument();
  });
});

/** Builds a prepared session whose candidates are numbered from `candidate-1` in status order. */
function skillImportSession(
  statuses: ReadonlyArray<SkillImportCandidateStatus>,
): SkillImportSession {
  return {
    sessionId: "import-1",
    status: "prepared",
    createdAt: 1n,
    candidates: statuses.map((status, index) => ({
      candidateId: `candidate-${index + 1}`,
      name: `skill-${index + 1}`,
      description: "Imported skill",
      sourcePath: `skill-${index + 1}/SKILL.md`,
      fileCount: 1,
      totalSize: 12n,
      status,
      errorCode: status === "invalid" ? "name_missing" : null,
      pluginMatches: [],
      existingSkill:
        status === "conflict"
          ? {
              skillId: `existing-${index + 1}`,
              updatedAt: 1n,
              description: "Existing skill",
            }
          : null,
    })),
    progress: { total: 0, processed: 0, results: [] },
  };
}

/**
 * Opens the skill import dialog and records what it prepares and commits. It starts on the frozen
 * session, or on the source picker when `archivePath` names the file the user will choose.
 */
function renderSkillImportDialog(
  session: SkillImportSession,
  extras?: {
    restoreName?: string;
    archivePath?: string;
    installedSkills?: Skill[];
  },
) {
  const prepareRequests: PrepareSkillImportRequest[] = [];
  const commitRequests: CommitSkillImportRequest[] = [];
  const state = createFixtureState();
  state.skills = extras?.installedSkills ?? [];
  const clientHandlers: TestHandlers = createFixtureHandlers(state);
  const client = createTestClient(clientHandlers);
  clientHandlers.getSkillImport = async () => ({ session });
  clientHandlers.prepareSkillImport = async (request) => {
    prepareRequests.push(request);
    return { session };
  };
  clientHandlers.commitSkillImport = async (request) => {
    commitRequests.push(request);
    return {
      sessionId: request.sessionId,
      status: "completed",
      progress: session.progress,
    };
  };
  const Wrapper = createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );
  const platform = createStubPlatform();
  platform.selectPath = async () => extras?.archivePath ?? null;
  render(
    <Wrapper>
      <AppI18nProvider>
        <PlatformProvider adapter={platform}>
          <SkillImportDialog
            open
            onOpenChange={() => undefined}
            onCompleted={() => undefined}
            initialSession={extras?.archivePath ? null : session}
            restoreName={extras?.restoreName}
          />
        </PlatformProvider>
      </AppI18nProvider>
    </Wrapper>,
  );
  return { prepareRequests, commitRequests };
}

/** Keeps restoreName in React state so successful restore can drop the name constraint. */
function renderRestoreImportDialog(session: SkillImportSession) {
  const clientHandlers: TestHandlers =
    createFixtureHandlers(createFixtureState());
  const client = createTestClient(clientHandlers);
  clientHandlers.getSkillImport = async () => ({ session });
  const Wrapper = createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );

  function Harness() {
    const [restoreName, setRestoreName] = useState<string | null>(
      "web-tools-guide",
    );
    return (
      <SkillImportDialog
        open
        restoreName={restoreName}
        onClearRestore={() => setRestoreName(null)}
        onOpenChange={() => undefined}
        onCompleted={() => undefined}
        initialSession={session}
      />
    );
  }

  return render(
    <Wrapper>
      <AppI18nProvider>
        <PlatformProvider adapter={createStubPlatform()}>
          <Harness />
        </PlatformProvider>
      </AppI18nProvider>
    </Wrapper>,
  );
}
function renderCatalogEntries(kind: "agent" | "skill", length: number) {
  const rows = Array.from({ length }, (_, i) => ({
    id: String(i),
    namespace: "local",
    name: "entry-" + i,
    description: "Description",
  }));
  renderSettings(kind, (handlers) => {
    handlers.listAgents = async () => ({ agents: rows });
    handlers.listSkills = async () => ({
      storageRootReachable: true,
      skills: rows.map((row) => ({
        ...row,
        source: { kind: "local" as const },
        availability: "available" as const,
      })),
    });
  });
}

it.each(["agent", "skill"] as const)(
  "tabs through newly revealed %s actions after expanding eight entries",
  async (kind) => {
    const user = userEvent.setup();
    renderCatalogEntries(kind, 8);
    const toggle = await screen.findByRole("button", {
      name: /展开全部|Show all/,
    });
    const last = screen.getAllByRole("listitem")[5]!;
    within(last).getAllByRole("button").at(-1)!.focus();
    await user.tab();
    expect(toggle).toHaveFocus();
    await user.keyboard("{Enter}");
    const items = screen.getAllByRole("listitem");
    expect(items[6]).toHaveFocus();
    for (const item of items.slice(6)) {
      for (const action of within(item).getAllByRole("button")) {
        await user.tab();
        expect(action).toHaveFocus();
      }
    }
    await user.tab();
    expect(toggle).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(toggle).toHaveFocus();
    expect(screen.getAllByRole("listitem")).toHaveLength(6);
  },
);
it.each(["agent", "skill"] as const)(
  "progressively reveals %s results and searches the entire catalog",
  async (kind) => {
    const user = userEvent.setup();
    renderCatalogEntries(kind, 101);
    await screen.findByText("entry-0");
    expect(screen.getAllByRole("listitem")).toHaveLength(6);
    const toggle = screen.getByRole("button", {
      name: /^(展开全部|Show all)$/,
    });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveFocus();
    expect(screen.getAllByRole("listitem")).toHaveLength(12);
    await user.click(
      screen.getByRole("button", { name: /继续显示|Show more/ }),
    );
    expect(screen.getAllByRole("listitem")).toHaveLength(24);
    const search = screen.getByRole("textbox");
    await user.type(search, "entry-99");
    expect(screen.getByText("entry-99")).toBeVisible();
    expect(screen.queryByRole("combobox")).toBeNull();
    await user.type(search, "x");
    expect(screen.getByText(/没有匹配项|No matches/)).toBeVisible();
    await user.click(
      screen.getByRole("button", { name: /清除搜索|Clear search/ }),
    );
    expect(search).toHaveFocus();
    expect(screen.getByText("entry-23")).toBeVisible();
    const collapse = screen.getByRole("button", {
      name: /^(收起列表|Collapse list)$/,
    });
    await user.click(collapse);
    expect(screen.getAllByRole("listitem")).toHaveLength(6);
    expect(collapse).toHaveFocus();
  },
);
it("keeps space for offscreen rows and remounts them when scrolling back", async () => {
  const user = userEvent.setup();
  const observers = new Map<Element, (visible: boolean) => void>();
  class Observer {
    constructor(
      private notify: (entries: Partial<IntersectionObserverEntry>[]) => void,
    ) {}
    observe(element: Element) {
      observers.set(element, (isIntersecting) =>
        this.notify([
          {
            target: element,
            isIntersecting,
            boundingClientRect: new DOMRect(0, 0, 600, 840),
          },
        ]),
      );
    }
    disconnect() {}
  }
  vi.stubGlobal("IntersectionObserver", Observer);
  try {
    const rows = Array.from({ length: 48 }, (_, i) => ({
      id: String(i),
      namespace: "local",
      name: "entry-" + i,
      description: "Description",
    }));
    renderSettings("agent", (handlers) => {
      handlers.listAgents = async () => ({ agents: rows });
    });
    await user.click(
      await screen.findByRole("button", { name: /^(展开全部|Show all)$/ }),
    );
    const more = screen.getByRole("button", { name: /继续显示|Show more/ });
    await act(async () => {
      observers.get(more)!(true);
    });
    expect(screen.getByText("entry-23")).toBeVisible();
    const block = [...observers.keys()].find((el) =>
      el.contains(screen.getByText("entry-0")),
    )!;
    act(() => observers.get(block)!(false));
    expect(block).toHaveStyle({ height: "840px" });
    expect(screen.queryByText("entry-0")).toBeNull();
    expect(screen.getByText("entry-23")).toBeVisible();
    act(() => observers.get(block)!(true));
    expect(screen.getByText("entry-0")).toBeVisible();
    await user.click(
      screen.getByRole("button", { name: /收起列表|Collapse list/ }),
    );
    expect(screen.getAllByRole("listitem")).toHaveLength(6);
  } finally {
    vi.unstubAllGlobals();
  }
});
it.each(["agent", "skill"] as const)(
  "puts a newly created %s above the previous results",
  async (kind) => {
    const user = userEvent.setup();
    const rows = Array.from({ length: 40 }, (_, i) => ({
      id: String(i),
      namespace: "local",
      name: "existing-" + i,
      description: "Example",
      source: { kind: "local" as const },
      availability: "available" as const,
    }));
    renderSettings(kind, (handlers) => {
      handlers.listAgents = async () => ({ agents: [...rows] });
      handlers.listSkills = async () => ({
        skills: [...rows],
        storageRootReachable: true,
      });
      handlers.createAgent = async (req) => {
        const agent = { ...rows[0]!, ...req, id: "new" };
        rows.push(agent);
        return { agent };
      };
      handlers.createSkill = async (req) => {
        const skill = { ...rows[0]!, ...req, id: "new" };
        rows.push(skill);
        return { skill };
      };
    });
    await screen.findByText("existing-0");
    await user.type(screen.getByRole("textbox"), "existing-2");
    await user.click(
      screen.getByRole("button", {
        name: kind === "agent" ? "新建 Role" : "新建 Skill",
      }),
    );
    await user.type(
      screen.getByLabelText(kind === "agent" ? "标题" : "名称"),
      "new-record",
    );
    await user.type(screen.getByLabelText("描述"), "Fresh");
    await user.type(screen.getByLabelText("内容"), "Instructions");
    await user.click(screen.getByRole("button", { name: "保存" }));
    await screen.findByText("new-record");
    expect(screen.getByRole("textbox")).toHaveValue("");
    expect(screen.getAllByRole("listitem")[0]).toHaveTextContent("new-record");
  },
);

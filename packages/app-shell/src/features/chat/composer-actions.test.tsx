import { fireEvent, render, screen } from "@testing-library/react";
import type { Skill } from "@ora/contracts";
import { describe, expect, it, vi } from "vitest";
import { appI18n } from "../../i18n/i18n-instance";
import { AgentCommandIcon } from "./agent-command-icons.tsx";
import { agentCommandIconName } from "./agent-command-icon-name";
import { ComposerActionMenu } from "./composer-action-menu";

vi.mock("../../state/hooks/use-installed-plugins", () => ({
  usePluginSourceName: () => () => "local",
}));
import {
  ancestorDirectories,
  buildComposerFileActions,
  buildComposerActions,
  fileBasename,
  fileParentPath,
  filterComposerActions,
  isExcludedAction,
  searchQuickActions,
  MAX_COMPOSER_FILE_ACTIONS,
  mentionEntriesFromDirectoryListing,
  mentionEntriesFromFileSearch,
  rankComposerMentionEntries,
  mentionRelevanceScore,
  takeComposerFilePaths,
  visibleComposerActions,
} from "./composer-actions";

void appI18n;

describe("takeComposerFilePaths", () => {
  it("stops after the menu cap without requiring a full array first", () => {
    function* infinitePaths() {
      let index = 0;
      for (;;) {
        yield `src/file-${index}.ts`;
        index += 1;
      }
    }
    expect(takeComposerFilePaths(infinitePaths())).toEqual(
      Array.from(
        { length: MAX_COMPOSER_FILE_ACTIONS },
        (_, index) => `src/file-${index}.ts`,
      ),
    );
  });
});

describe("mentionEntriesFromDirectoryListing", () => {
  it("ranks empty-query hits as directories first, then A–Z by basename", () => {
    expect(
      rankComposerMentionEntries(
        mentionEntriesFromDirectoryListing([
          { path: "README.md", kind: "file" },
          { path: "src", kind: "directory" },
          { path: "packages", kind: "directory" },
          { path: "app.ts", kind: "file" },
        ]),
        "",
      ),
    ).toEqual([
      { path: "packages", kind: "directory" },
      { path: "src", kind: "directory" },
      { path: "app.ts", kind: "file" },
      { path: "README.md", kind: "file" },
    ]);
  });
});

describe("mentionRelevanceScore", () => {
  it("matches Windows-style queries against slash-normalized paths", () => {
    expect(
      mentionRelevanceScore(
        { path: "src/utils/index.ts", kind: "file" },
        "src\\utils",
      ),
    ).toBeGreaterThan(0);
  });
});

describe("rankComposerMentionEntries", () => {
  it("prefers basename matches over weak path hits, without burying files under every folder", () => {
    expect(
      rankComposerMentionEntries(
        [
          { path: "vendor/legacy-app/readme.md", kind: "file" },
          { path: "packages", kind: "directory" },
          { path: "src/app.ts", kind: "file" },
          { path: "packages/app-shell", kind: "directory" },
        ],
        "app",
      ).map((entry) => entry.path),
    ).toEqual([
      "packages/app-shell",
      "src/app.ts",
      "vendor/legacy-app/readme.md",
      "packages",
    ]);
  });

  it("still surfaces a late strong basename match beyond the old early pool", () => {
    const earlyNoise = Array.from({ length: 250 }, (_, index) => ({
      path: `noise/file-${index}.ts`,
      kind: "file" as const,
    }));
    expect(
      rankComposerMentionEntries(
        [...earlyNoise, { path: "src/app.ts", kind: "file" }],
        "app",
      )[0],
    ).toEqual({ path: "src/app.ts", kind: "file" });
  });
});

describe("mentionEntriesFromFileSearch", () => {
  it("includes matching ancestor directories and ranks them with files", () => {
    expect(
      rankComposerMentionEntries(
        mentionEntriesFromFileSearch(
          [
            { kind: "file", path: "packages/ui/button.tsx" },
            { kind: "file", path: "packages/app-shell/composer.tsx" },
          ],
          "pack",
        ),
        "pack",
      ),
    ).toEqual([
      { path: "packages", kind: "directory" },
      { path: "packages/app-shell", kind: "directory" },
      { path: "packages/ui", kind: "directory" },
      { path: "packages/ui/button.tsx", kind: "file" },
      { path: "packages/app-shell/composer.tsx", kind: "file" },
    ]);
  });

  it("omits ancestors that do not match the query", () => {
    expect([
      ...mentionEntriesFromFileSearch(
        [{ kind: "file", path: "src/app.ts" }],
        "app",
      ),
    ]).toEqual([{ path: "src/app.ts", kind: "file" }]);
  });
});

describe("ancestorDirectories", () => {
  it("returns root-first parents", () => {
    expect(ancestorDirectories("a/b/c.ts")).toEqual(["a", "a/b"]);
    expect(ancestorDirectories("c.ts")).toEqual([]);
  });
});

describe("buildComposerFileActions", () => {
  it("uses basename labels and parent-path descriptions", () => {
    expect(
      buildComposerFileActions([
        { path: "src/app.ts", kind: "file" },
        { path: "README.md", kind: "file" },
        { path: "src", kind: "directory" },
      ]),
    ).toEqual([
      {
        id: "file:src/app.ts",
        group: "files",
        label: "app.ts",
        description: "src",
        path: "src/app.ts",
        entryKind: "file",
      },
      {
        id: "file:README.md",
        group: "files",
        label: "README.md",
        description: ".",
        path: "README.md",
        entryKind: "file",
      },
      {
        id: "file:src",
        group: "files",
        label: "src",
        description: ".",
        path: "src",
        entryKind: "directory",
      },
    ]);
  });

  it("dedupes paths and caps the action list", () => {
    const entries = Array.from(
      { length: MAX_COMPOSER_FILE_ACTIONS + 5 },
      (_, index) => ({
        path: `pkg/file-${index}.ts`,
        kind: "file" as const,
      }),
    );
    entries.push({ path: "pkg/file-0.ts", kind: "file" });
    const actions = buildComposerFileActions(entries);
    expect(actions).toHaveLength(MAX_COMPOSER_FILE_ACTIONS);
    expect(
      new Set(
        actions.flatMap((action) =>
          action.group === "files" ? [action.path] : [],
        ),
      ).size,
    ).toBe(MAX_COMPOSER_FILE_ACTIONS);
  });
});

describe("file path helpers", () => {
  it("splits basenames and parents across separators", () => {
    expect(fileBasename("a/b\\c.ts")).toBe("c.ts");
    expect(fileParentPath("a/b/c.ts")).toBe("a/b");
    expect(fileParentPath("c.ts")).toBe(".");
  });
});

describe("filterComposerActions", () => {
  it("matches file actions by full path as well as label", () => {
    const actions = buildComposerFileActions([
      { path: "packages/app-shell/composer.tsx", kind: "file" },
      { path: "apps/desktop/main.rs", kind: "file" },
    ]);
    expect(
      filterComposerActions(actions, "app-shell").flatMap((action) =>
        action.group === "files" ? [action.path] : [],
      ),
    ).toEqual(["packages/app-shell/composer.tsx"]);
  });
});

describe("searchQuickActions", () => {
  const commands = [
    ...Array.from({ length: 1000 }, (_, index) => ({
      name: "check-" + index,
      description: "review a change",
    })),
    { name: "code-review", description: "" },
    { name: "review-branch", description: "" },
    { name: "review", description: "" },
  ].map((command) => ({
    id: "command:" + command.name,
    group: "commands" as const,
    label: command.name,
    description: command.description,
    command,
  }));

  it("keeps the exact hit visible ahead of prefix, substring and description matches in a large catalog", () => {
    const results = searchQuickActions(commands, "  ReViEw  ");
    expect(results).toHaveLength(1003);
    expect(
      visibleComposerActions(results, new Set()).map((action) => action.label),
    ).toEqual(["review", "review-branch", "code-review", "check-0", "check-1"]);
    expect(searchQuickActions(commands, "  ")).toBe(commands);
    expect(commands[0].label).toBe("check-0");
  });

  it("accepts pasted command tokens without changing slash palette matching", () => {
    expect(
      searchQuickActions(commands, "/review").map((action) => action.label),
    ).toEqual(["review", "review-branch"]);
    expect(filterComposerActions(commands, "/review")).toEqual([]);
  });
});

describe("visibleComposerActions", () => {
  it("does not collapse the files group", () => {
    const files = buildComposerFileActions(
      Array.from({ length: 12 }, (_, index) => ({
        path: `src/file-${index}.ts`,
        kind: "file" as const,
      })),
    );
    expect(visibleComposerActions(files, new Set())).toHaveLength(12);
  });
});

describe("agent command icons", () => {
  it.each([
    ["plan", "list-details"],
    ["mcp", "plug-connected"],
    ["skills", "tool"],
    ["status", "activity"],
    ["review", "clipboard-check"],
    ["review-branch", "git-branch"],
    ["review-commit", "git-commit"],
    ["compact", "layout-list"],
    ["goal", "target"],
    ["rename", "edit"],
    ["logout", "logout"],
    ["$circus", "topology-star"],
    ["$computer-use:computer-use", "device-desktop"],
    ["$documents:documents", "file-text"],
    ["$pdf:pdf", "file-type-pdf"],
    ["$plan:plan", "map"],
    ["$presentations:Presentations", "presentation"],
    ["$spreadsheets:Spreadsheets", "table"],
    ["$spreadsheets:excel-live-control", "file-spreadsheet"],
    ["$template-creator:template-creator", "template"],
    ["$visualize:visualize", "chart-dots-3"],
    ["$imagegen", "photo"],
    ["$openai-docs", "book"],
    ["$review-agent", "clipboard-search"],
    ["$skill-creator", "sparkles"],
    ["$skill-installer", "download"],
    ["unknown", "bolt"],
    ["constructor", "bolt"],
    ["toString", "bolt"],
  ])("renders the %s Tabler icon", (commandName, iconName) => {
    const { container } = render(
      <AgentCommandIcon commandName={commandName} className="size-4" />,
    );

    expect(container.querySelector("svg")).toHaveClass(
      `tabler-icon-${iconName}`,
    );
  });

  it("maps known command names exactly and safely falls back", () => {
    expect(
      ["plan", "mcp", "skills", "status", "review"].map(agentCommandIconName),
    ).toEqual(["plan", "mcp", "skills", "status", "review"]);
    expect(agentCommandIconName("skills-extra")).toBe("fallback");
    expect(agentCommandIconName("constructor")).toBe("fallback");
    expect(agentCommandIconName("toString")).toBe("fallback");
  });

  it("keeps command icon wiring distinct from a same-name Skill row", () => {
    const actions = buildComposerActions({
      skills: [
        {
          id: "skill-review",
          namespace: "local",
          name: "review",
          description: "A Skill with the same name",
          source: { kind: "local" },
          availability: "available",
        },
      ],
      commands: [
        { name: "review", description: "Review changes" },
        { name: "mystery", description: "Unknown command" },
      ],
      roles: [],
      plugins: [],
      translatePluginSummary: (key) => key,
      includeAttachments: false,
      attachmentLabel: "",
      attachmentDescription: "",
    });
    const { container } = render(
      <ComposerActionMenu
        id="integration-menu"
        actions={actions}
        activeIndex={0}
        expandedGroups={new Set(["skills", "commands"])}
        optionRefs={{ current: [] }}
        onActiveIndexChange={() => {}}
        onToggleGroup={() => {}}
        onSelect={() => {}}
      />,
    );

    const reviewRows = Array.from(
      container.querySelectorAll('[role="option"]'),
    ).filter((row) => row.textContent?.includes("review"));
    expect(reviewRows).toHaveLength(2);
    expect(
      reviewRows.map((row) => row.querySelector("svg")?.getAttribute("class")),
    ).toEqual(
      expect.arrayContaining([
        expect.stringContaining("tabler-icon-clipboard-check"),
        expect.stringContaining("tabler-icon-sparkles"),
      ]),
    );
    expect(container.querySelector('[role="option"] svg')).toHaveAttribute(
      "aria-hidden",
      "true",
    );
    const mysteryRow = Array.from(
      container.querySelectorAll('[role="option"]'),
    ).find((row) => row.textContent?.includes("mystery"));
    expect(mysteryRow?.querySelector("svg")).toHaveClass("tabler-icon-bolt");
  });
});

describe("Skills in a project on a server", () => {
  const skill = (id: string): Skill => ({
    id,
    namespace: "local",
    name: id,
    description: `Does ${id}`,
    source: { kind: "local" },
    availability: "available",
  });
  const actions = buildComposerActions({
    skills: [skill("linked"), skill("review")],
    skillExclusions: { linked: "outside_link" },
    commands: [],
    roles: [],
    plugins: [],
    translatePluginSummary: (key) => key,
    includeAttachments: false,
    attachmentLabel: "",
    attachmentDescription: "",
  });

  it("lists those that cannot be used last", () => {
    expect(
      actions.map((action) => [action.label, isExcludedAction(action)]),
    ).toEqual([
      ["review", false],
      ["linked", true],
    ]);
  });

  it("puts what is used on the server first and names both machines", async () => {
    await appI18n.changeLanguage("zh-CN");
    const mixed = buildComposerActions({
      skills: [skill("review")],
      commands: [{ name: "review", description: "The Agent's own" }],
      roles: [],
      plugins: [],
      translatePluginSummary: (key) => key,
      includeAttachments: false,
      attachmentLabel: "",
      attachmentDescription: "",
    });
    const menu = (tellsMachines: boolean) => (
      <ComposerActionMenu
        id="machines"
        actions={mixed}
        activeIndex={0}
        expandedGroups={new Set()}
        optionRefs={{ current: [] }}
        tellsMachines={tellsMachines}
        onActiveIndexChange={() => {}}
        onToggleGroup={() => {}}
        onSelect={() => {}}
      />
    );
    const groups = () =>
      screen
        .getAllByRole("group")
        .map((group) => [
          document.getElementById(group.getAttribute("aria-labelledby")!)
            ?.textContent,
          group.querySelector('[role="option"]')?.getAttribute("aria-selected"),
        ]);
    const { rerender } = render(menu(true));
    expect(groups()).toEqual([
      ["Skills在服务器上使用", "true"],
      ["Agent 命令Agent 自带，在本机使用", "false"],
    ]);
    rerender(menu(false));
    expect(groups().map(([name]) => name)).toEqual(["Skills", "Agent 命令"]);
  });

  it("says why one cannot be picked and does not pick it", async () => {
    await appI18n.changeLanguage("zh-CN");
    const onSelect = vi.fn();
    render(
      <ComposerActionMenu
        id="server-menu"
        actions={actions}
        activeIndex={0}
        expandedGroups={new Set()}
        optionRefs={{ current: [] }}
        notices={["one", "two"]}
        onActiveIndexChange={() => {}}
        onToggleGroup={() => {}}
        onSelect={onSelect}
      />,
    );
    const excluded = screen.getByRole("option", { name: "linked" });
    expect(excluded).toHaveAttribute("aria-disabled", "true");
    expect(excluded).toHaveTextContent(
      "不能用于服务器：目录里有指向目录外的链接",
    );
    fireEvent.click(excluded);
    fireEvent.click(screen.getByRole("option", { name: "review" }));
    expect(onSelect.mock.calls).toEqual([[actions[0]]]);
    expect(screen.getAllByRole("status").map((row) => row.textContent)).toEqual(
      ["one", "two"],
    );
  });
});

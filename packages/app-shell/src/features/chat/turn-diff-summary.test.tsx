import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { ChatToolCall, ChatTurn } from "@ora/chat";
import { AppI18nProvider } from "../../i18n/i18n";
import { TaskChangesNavigationProvider } from "../diff/task-changes-navigation";
import { collectTurnDiffFiles } from "./turn-diff-files";
import { TurnDiffSummary } from "./turn-diff-summary";
import { collectTurnArtifactPaths } from "./chat-link/artifact-index";

/** Creates one completed file-edit tool without involving the ACP transport. */
function editTool(
  id: string,
  path: string,
  oldText: string,
  newText: string,
): ChatToolCall {
  return {
    kind: "toolCall",
    id,
    title: `Edit ${path}`,
    toolKind: "edit",
    status: "completed",
    content: [{ type: "diff", path, oldText, newText }],
    locations: [{ path }],
    createdAt: 10,
    updatedAt: 20,
  };
}

/** Creates one response turn with a stable user message for component tests. */
function turn(
  items: ChatToolCall[],
  status: ChatTurn["status"] = "completed",
): ChatTurn {
  return {
    id: "turn-1",
    userMessage: {
      kind: "message",
      id: "user-1",
      role: "user",
      content: "Make the change",
      createdAt: 1,
    },
    items,
    status,
    stopReason: status === "completed" ? "end_turn" : null,
    error: null,
    createdAt: 1,
  };
}

describe("turn diff summary", () => {
  it("takes a path that differs from the project directory in case for a file of the project only on this computer", () => {
    const inside = editTool("a", "/data/app/item.ts", "a", "b");
    const other = editTool("b", "/data/App/item.ts", "c", "d");
    const paths = (matchCase: boolean) =>
      collectTurnDiffFiles(turn([inside, other]), "/data/app", matchCase).map(
        ({ path }) => path,
      );
    // On this computer both name the same file, and its edits are merged.
    expect(paths(false)).toEqual(["item.ts"]);
    // On a server they are two files, and the second one is not in the project.
    expect(paths(true)).toEqual(["item.ts", "/data/App/item.ts"]);
  });

  it("keeps statusless ACP diffs only on successful turns and merges path aliases", () => {
    const first = editTool("a", "/repo/src/item.ts", "a", "b");
    delete first.status;
    const last = editTool("b", "./src/item.ts", "b", "c");
    const failed = editTool("c", "failed", "", "no");
    failed.status = "failed";
    expect(collectTurnDiffFiles(turn([first, last, failed]), "/repo")).toEqual([
      {
        path: "src/item.ts",
        oldText: "a",
        newText: "c",
        additions: 1,
        deletions: 1,
      },
    ]);
    expect(collectTurnDiffFiles(turn([first], "cancelled"))).toEqual([]);
    expect(
      collectTurnDiffFiles({ ...turn([first]), stopReason: "max_tokens" }),
    ).toEqual([]);
    expect(
      collectTurnDiffFiles({ ...turn([first]), stopReason: null }),
    ).toEqual([]);
  });

  it("does not advertise unconfirmed replacements as edits", () => {
    const edit = editTool("a", "item.ts", "", "");
    edit.content = [];
    edit.rawInput = { old_string: "old", new_string: "new" };
    for (const tool of [
      { ...edit, status: "pending" as const },
      { ...edit, settledByTurnEnd: true },
    ]) {
      const response = turn([tool]);
      expect(collectTurnDiffFiles(response)).toEqual([]);
      expect(collectTurnArtifactPaths(response).edited).toEqual([]);
    }
  });

  it("does not compare a replacement fragment with an unrelated full snapshot", () => {
    const edit = editTool("a", "item.ts", "", "");
    edit.content = [];
    edit.rawInput = { oldString: "gone\n", newString: "" };
    const full = editTool("b", "item.ts", "keep\n", "keep\nnew\n");
    expect(collectTurnDiffFiles(turn([edit, full]))).toMatchObject([
      { additions: 1, deletions: 1 },
    ]);
  });

  it("includes completed raw string replacements and preserves an empty replacement", () => {
    const edit = editTool("a", "item.ts", "", "");
    edit.content = [];
    edit.rawInput = {
      file_path: "item.ts",
      old_string: "gone",
      new_string: "",
    };
    expect(collectTurnDiffFiles(turn([edit]))).toEqual([
      {
        path: "item.ts",
        oldText: "gone",
        newText: "",
        additions: 0,
        deletions: 1,
      },
    ]);
  });

  it("counts distinct replacements in a single file without dropping earlier edits", () => {
    const edits = ["one", "two"].map((oldString) => ({
      ...editTool(oldString, "a.ts", "", ""),
      content: [],
      rawInput: { oldString, newString: "changed" },
    }));
    expect(collectTurnDiffFiles(turn(edits))).toMatchObject([
      { path: "a.ts", additions: 2, deletions: 2 },
    ]);
  });

  it("keeps all ACP files without inventing raw-only or failed changes", () => {
    const edit = editTool("a", "src/a", "", "new");
    edit.content.push({
      type: "diff",
      path: "src/b",
      oldText: "removed",
      newText: "",
    });
    edit.rawInput = { path: "extra", content: "ignored" };
    const pending = editTool("b", "pending", "", "");
    pending.content = [];
    pending.rawInput = { content: "not confirmed" };
    delete pending.status;
    const failed = editTool("c", "failed", "", "failed");
    failed.status = "failed";
    expect(
      collectTurnDiffFiles(turn([edit, pending, failed])).map(
        (file) => file.path,
      ),
    ).toEqual(["src/a", "src/b"]);
  });

  it("merges repeated edits and reports the final per-file line totals", () => {
    expect(
      collectTurnDiffFiles(
        turn([
          editTool(
            "edit-1",
            "src/main.ts",
            "const value = 1;\n",
            "const value = 2;\n",
          ),
          editTool(
            "edit-2",
            "src/main.ts",
            "const value = 2;\n",
            "const value = 3;\n",
          ),
          editTool("edit-3", "src/new.ts", "", "export {};\n"),
        ]),
      ),
    ).toEqual([
      {
        path: "src/main.ts",
        oldText: "const value = 1;\n",
        newText: "const value = 3;\n",
        additions: 1,
        deletions: 1,
      },
      {
        path: "src/new.ts",
        oldText: "",
        newText: "export {};\n",
        additions: 1,
        deletions: 0,
      },
    ]);
  });

  it("opens the selected file in the diff viewer", async () => {
    const user = userEvent.setup();
    const openDiff = vi.fn();
    render(
      <AppI18nProvider>
        <TaskChangesNavigationProvider
          onOpenDiff={openDiff}
          onOpenWorkspaceFile={vi.fn()}
        >
          <TurnDiffSummary
            turn={turn([
              editTool(
                "edit-1",
                "src/main.ts",
                "const value = 1;\n",
                "const value = 2;\n",
              ),
            ])}
          />
        </TaskChangesNavigationProvider>
      </AppI18nProvider>,
    );

    await user.click(screen.getByRole("button", { name: /src\/main\.ts/ }));

    expect(openDiff).toHaveBeenCalledWith("src/main.ts");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("collapses and reopens the changed file list from its summary header", async () => {
    const user = userEvent.setup();
    render(
      <AppI18nProvider>
        <TurnDiffSummary
          turn={turn([
            editTool(
              "edit-1",
              "src/main.ts",
              "const value = 1;\n",
              "const value = 2;\n",
            ),
          ])}
        />
      </AppI18nProvider>,
    );

    const fileButton = () =>
      screen.queryByRole("button", { name: /src\/main\.ts/ });
    expect(fileButton()).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", {
        name: /收起变更文件列表|Collapse changed files/,
      }),
    );
    expect(fileButton()).not.toBeInTheDocument();

    await user.click(
      screen.getByRole("button", {
        name: /展开变更文件列表|Expand changed files/,
      }),
    );
    expect(fileButton()).toBeInTheDocument();
  });

  it("shows a full-content OpenCode write when the adapter omits ACP diff content", async () => {
    const user = userEvent.setup();
    const openDiff = vi.fn();
    const newFile = editTool("write-1", "quicksort.py", "", "");
    newFile.content = [];
    newFile.locations = [
      {
        path: "C:\\Users\\Blue\\AppData\\Roaming\\space.ora.desktop\\worktrees\\task-1\\quicksort.py",
      },
    ];
    newFile.rawInput = {
      filePath: newFile.locations[0].path,
      content: "def quicksort(values):\n    return values\n",
    };

    render(
      <AppI18nProvider>
        <TaskChangesNavigationProvider
          onOpenDiff={openDiff}
          onOpenWorkspaceFile={vi.fn()}
        >
          <TurnDiffSummary turn={turn([newFile])} />
        </TaskChangesNavigationProvider>
      </AppI18nProvider>,
    );

    const fileButton = screen.getByRole("button", {
      name: /quicksort\.py.*2.*0/,
    });
    await user.click(fileButton);

    expect(openDiff).toHaveBeenCalledWith("quicksort.py");
  });

  it("waits for turn completion before showing the summary", () => {
    render(
      <AppI18nProvider>
        <TurnDiffSummary
          turn={turn(
            [editTool("edit-1", "src/main.ts", "", "export {};\n")],
            "streaming",
          )}
        />
      </AppI18nProvider>,
    );

    expect(
      screen.queryByRole("button", { name: /src\/main\.ts/ }),
    ).not.toBeInTheDocument();
  });
});

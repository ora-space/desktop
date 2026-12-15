import { describe, expect, it } from "vitest";
import { displayPath } from "./turn-diff-files";

describe("displayPath", () => {
  it("preserves relative paths including repo directories named worktrees/<name>/", () => {
    expect(displayPath("src/app.ts")).toBe("src/app.ts");
    expect(displayPath("worktrees/a/src/x.ts")).toBe("worktrees/a/src/x.ts");
    expect(displayPath("worktrees\\b\\src\\x.ts")).toBe("worktrees/b/src/x.ts");
    expect(displayPath("packages/worktrees/demo/index.ts")).toBe(
      "packages/worktrees/demo/index.ts",
    );
  });

  it("strips managed worktree prefixes from POSIX absolute paths", () => {
    expect(displayPath("/data/worktrees/run-1/src/foo.ts")).toBe("src/foo.ts");
    expect(displayPath("/worktrees/run-1/a/b.ts")).toBe("a/b.ts");
    expect(displayPath("/etc/hosts")).toBe("/etc/hosts");
  });

  it("strips managed worktree prefixes from Windows drive-letter paths", () => {
    expect(displayPath("C:\\Users\\ora\\worktrees\\run-1\\src\\foo.ts")).toBe(
      "src/foo.ts",
    );
    expect(displayPath("D:/project/.data/worktrees/task-1/a/b.ts")).toBe(
      "a/b.ts",
    );
    expect(displayPath("C:\\repo\\src\\foo.ts")).toBe("C:\\repo\\src\\foo.ts");
  });

  it("strips managed worktree prefixes from UNC paths", () => {
    expect(
      displayPath("\\\\server\\share\\worktrees\\run-1\\src\\foo.ts"),
    ).toBe("src/foo.ts");
  });

  it("strips managed worktree prefixes from driveless Windows root paths", () => {
    expect(displayPath("\\worktrees\\run-1\\src\\foo.ts")).toBe("src/foo.ts");
    expect(displayPath("\\data\\worktrees\\run-1\\nested\\bar.ts")).toBe(
      "nested/bar.ts",
    );
  });
});

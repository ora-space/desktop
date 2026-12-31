import { describe, expect, it } from "vitest";
import { countChanges, parseTaskDiffPatch } from "./task-diff-data";

const PATCH = [
  "diff --git a/src/main.ts b/src/main.ts",
  "index 3bd1f0e..17c13d8 100644",
  "--- a/src/main.ts",
  "+++ b/src/main.ts",
  "@@ -1,2 +1,2 @@",
  " const stable = true;",
  "-const value = 1;",
  "+const value = 2;",
  "",
].join("\n");

describe("task diff view mapping", () => {
  it("keeps empty and binary paths intact without overriding a rename", () => {
    const files = parseTaskDiffPatch(
      [
        "diff --git a/empty file.txt b/empty file.txt",
        "new file mode 100644",
        "index 0000000..e69de29",
        "diff --git a/test b/bin.dat b/test b/bin.dat",
        "deleted file mode 100644",
        "index eaf36c1..0000000",
        "Binary files a/test b/bin.dat and /dev/null differ",
        "diff --git a/old name b/new name",
        "similarity index 100%",
        "rename from old name",
        "rename to new name",
      ].join("\n"),
    );
    expect(files).toMatchObject([
      { type: "add", newPath: "empty file.txt" },
      { type: "delete", oldPath: "test b/bin.dat", isBinary: true },
      { type: "rename", oldPath: "old name", newPath: "new name" },
    ]);
  });
  it("removes Git's path delimiter without trimming filenames or patch lines", () => {
    const name = "src/新增 file.ts ";
    const [file] = parseTaskDiffPatch(
      PATCH.replaceAll("src/main.ts", name)
        .replaceAll(name + "\n", name + "\t\n")
        .replace("+const value = 2;", "+++ b/real content\t"),
    );
    expect([file?.oldPath, file?.newPath]).toEqual([name, name]);
    expect(file?.hunks[0]?.changes.at(-1)?.content).toBe("++ b/real content\t");
  });
  it("maps an empty backend patch to an empty file list", () => {
    expect(parseTaskDiffPatch(" \r\n")).toEqual([]);
  });

  it("counts additions and deletions from parsed backend patches", () => {
    expect(countChanges(parseTaskDiffPatch(PATCH))).toEqual({
      additions: 1,
      deletions: 1,
    });
  });
});

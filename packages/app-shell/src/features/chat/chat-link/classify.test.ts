import { describe, expect, it } from "vitest";
import { classifyChatCandidate } from "./classify";
import type { SessionArtifactIndex } from "./artifact-index";

const index: SessionArtifactIndex = {
  edited: ["src/main.rs"],
  referenced: ["src/lib.rs", "README.md"],
};

describe("classifyChatCandidate", () => {
  it.each(["href", "inline-code"] as const)(
    "keeps checkout-named relative paths in %s links",
    (source) => {
      const classify = (raw: string) =>
        classifyChatCandidate({
          source,
          raw,
          cwd: "/repo",
          hasNavigation: true,
          index: {
            edited: ["repo/src/change.rs"],
            referenced: ["repo/src/main.rs"],
            directories: ["repo"],
            unknown: ["repo/build"],
          },
        });
      expect(classify("repo/src/main.rs:4:2")).toMatchObject({
        kind: "files",
        path: "repo/src/main.rs",
        line: 4,
        column: 2,
      });
      expect(classify("repo/src/change.rs")).toMatchObject({
        kind: "diff",
        path: "repo/src/change.rs",
      });
      expect(classify("repo/")).toMatchObject({
        kind: "directory",
        path: "repo",
      });
      expect(classify("repo/build")).toMatchObject({
        kind: "artifact",
        path: "repo/build",
      });
    },
  );

  it("does not treat an adjacent Windows checkout as local", () => {
    const result = classifyChatCandidate({
      source: "inline-code",
      raw: "C:\\Proj-evil\\src\\main.rs",
      cwd: "C:\\Proj",
      hasNavigation: true,
      canOpenDocument: true,
      index,
    });
    expect(result.kind).toBe("document");
  });

  it("routes edited inline paths to Diff and referenced paths to Files", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "src/main.rs",
        index,
        hasNavigation: true,
      }),
    ).toMatchObject({ kind: "diff", path: "src/main.rs" });
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "src/lib.rs",
        index,
        hasNavigation: true,
      }),
    ).toMatchObject({ kind: "files", path: "src/lib.rs" });
  });

  it("routes absolute and slash-terminated directory output to the Files tree", () => {
    const directoryIndex: SessionArtifactIndex = {
      edited: [],
      referenced: [],
      directories: ["C:/repo/cli", "docs"],
    };
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "C:\\repo\\cli",
        index: directoryIndex,
        hasNavigation: true,
        cwd: "C:/repo",
      }),
    ).toMatchObject({ kind: "directory", path: "cli" });
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "docs/",
        index: directoryIndex,
        hasNavigation: true,
      }),
    ).toMatchObject({ kind: "directory", path: "docs" });
  });

  it("prefers explicit file evidence over directory heuristics and conflicts", () => {
    expect(
      classifyChatCandidate({
        source: "href",
        raw: "scripts/install",
        index: {
          edited: [],
          referenced: ["scripts/install"],
          directories: ["scripts/install"],
        },
        hasNavigation: true,
      }),
    ).toMatchObject({ kind: "files", path: "scripts/install" });
  });

  it("links a directory the index holds both qualified and bare", () => {
    // One listing reaches the index twice: qualified with its listing root from
    // the visible output, and bare from `rawOutput`. Both name the same entry.
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "docs",
        index: {
          edited: [],
          referenced: ["C:/repo/main.py", "main.py"],
          directories: ["C:/repo/docs", "docs"],
        },
        hasNavigation: true,
        cwd: "C:/repo",
      }),
    ).toMatchObject({ kind: "directory", path: "docs" });
  });

  it("does not treat a bare href miss as a file the workspace cannot open", () => {
    expect(
      classifyChatCandidate({
        source: "href",
        raw: "packages",
        index: { edited: [], referenced: [] },
        hasNavigation: true,
      }),
    ).toEqual({ kind: "none" });
    expect(
      classifyChatCandidate({
        source: "href",
        raw: "app-shell",
        index: { edited: [], referenced: [] },
        hasNavigation: true,
      }),
    ).toEqual({ kind: "none" });
  });

  it("keeps only explicit trailing-slash href misses as directories", () => {
    expect(
      classifyChatCandidate({
        source: "href",
        raw: "scripts/install",
        index: { edited: [], referenced: [] },
        hasNavigation: true,
      }),
    ).toMatchObject({ kind: "files", path: "scripts/install" });
    expect(
      classifyChatCandidate({
        source: "href",
        raw: "scripts/generated/",
        index: { edited: [], referenced: [] },
        hasNavigation: true,
      }),
    ).toMatchObject({ kind: "directory", path: "scripts/generated/" });
  });

  it("opens an indexed checkout root as the Files root directory", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "C:/repo",
        index: {
          edited: [],
          referenced: [],
          directories: ["C:/repo"],
        },
        hasNavigation: true,
        cwd: "C:/repo",
      }),
    ).toMatchObject({ kind: "directory", path: "" });
  });

  it("keeps commands and type names as plain code", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "cargo test",
        index,
        hasNavigation: true,
      }),
    ).toEqual({ kind: "none" });
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "Option<T>",
        index,
        hasNavigation: true,
      }),
    ).toEqual({ kind: "none" });
  });

  it("links a unique bare filename to the index path, not the typed token", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "main.rs",
        index,
        hasNavigation: true,
      }),
    ).toMatchObject({ kind: "diff", path: "src/main.rs" });
  });

  it("does not link an ambiguous bare filename", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "main.rs",
        index: {
          edited: ["src/main.rs", "crates/app/src/main.rs"],
          referenced: [],
        },
        hasNavigation: true,
      }),
    ).toEqual({ kind: "none" });
  });

  it("does not link a bare filename that appears once in edited and once in referenced", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "main.rs",
        index: {
          edited: ["src/main.rs"],
          referenced: ["tests/main.rs"],
        },
        hasNavigation: true,
      }),
    ).toEqual({ kind: "none" });
  });

  it("links a bare README.md to the workspace-root file when nested copies also exist", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "README.md",
        index: {
          edited: [],
          referenced: ["README.md", "packages/app-shell/README.md"],
        },
        hasNavigation: true,
      }),
    ).toMatchObject({ kind: "files", path: "README.md" });
  });

  it("links a bare README.md to the shortest absolute root file without a cwd", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "README.md",
        index: {
          edited: [],
          referenced: [
            "D:/project/desktop/README.md",
            "D:/project/desktop/crates/engine/README.md",
          ],
        },
        hasNavigation: true,
        cwd: "D:/project/desktop",
      }),
    ).toMatchObject({ kind: "files", path: "README.md" });
  });

  it("does not guess among nested README.md files when no workspace-root copy exists", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "README.md",
        index: {
          edited: [],
          referenced: ["crates/a/README.md", "crates/b/README.md"],
        },
        hasNavigation: true,
      }),
    ).toEqual({ kind: "none" });
  });

  it("still opens Files for an explicit href when the bare filename is ambiguous", () => {
    expect(
      classifyChatCandidate({
        source: "href",
        raw: "README.md",
        index: {
          edited: [],
          referenced: ["README.md", "packages/app-shell/README.md"],
        },
        hasNavigation: true,
      }),
    ).toMatchObject({ kind: "files", path: "README.md" });
  });

  it("sends explicit file hrefs that miss the index to Files", () => {
    expect(
      classifyChatCandidate({
        source: "href",
        raw: "docs/guide.md",
        index,
        hasNavigation: true,
      }),
    ).toMatchObject({ kind: "files", path: "docs/guide.md" });
  });

  it("keeps http(s) as web links and ignores dangerous schemes", () => {
    expect(
      classifyChatCandidate({
        source: "href",
        raw: "https://example.com",
        index,
        hasNavigation: true,
      }),
    ).toEqual({ kind: "web", href: "https://example.com" });
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "https://example.com",
        index,
        hasNavigation: true,
      }),
    ).toEqual({ kind: "web", href: "https://example.com" });
    expect(
      classifyChatCandidate({
        source: "href",
        raw: "javascript:alert(1)",
        index,
        hasNavigation: true,
      }),
    ).toEqual({ kind: "none" });
  });

  it("does not link when the review layout has no navigation", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "src/main.rs",
        index,
        hasNavigation: false,
      }),
    ).toEqual({ kind: "none" });
  });

  it("strips the task cwd from an absolute ACP path before opening", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "src/main.rs",
        index: { edited: ["C:/Repo/src/main.rs"], referenced: [] },
        hasNavigation: true,
        cwd: "C:/Repo",
      }),
    ).toMatchObject({ kind: "diff", path: "src/main.rs", line: undefined });
  });

  it("passes parsed line numbers through to Diff", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "src/main.rs:12",
        index,
        hasNavigation: true,
      }),
    ).toMatchObject({ kind: "diff", path: "src/main.rs", line: 12 });
  });

  it("links a bare filename to the full relative path in the index", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "chat-file-link.test.tsx",
        index: {
          edited: [],
          referenced: [
            "packages/app-shell/src/features/chat/chat-link/chat-file-link.test.tsx",
          ],
        },
        hasNavigation: true,
      }),
    ).toMatchObject({
      kind: "files",
      path: "packages/app-shell/src/features/chat/chat-link/chat-file-link.test.tsx",
    });
  });

  it("strips cwd when linking a bare filename to an absolute index path", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "chat-file-link.test.tsx",
        index: {
          edited: [],
          referenced: [
            "E:/claude_code_project/desktop/packages/app-shell/src/features/chat/chat-link/chat-file-link.test.tsx",
          ],
        },
        hasNavigation: true,
        cwd: "E:/claude_code_project/desktop",
      }),
    ).toMatchObject({
      kind: "files",
      path: "packages/app-shell/src/features/chat/chat-link/chat-file-link.test.tsx",
    });
  });

  it("does not open Files for a suffix match of a file read outside the task cwd", () => {
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "crates/acp/src/lib.rs",
        index: {
          edited: [],
          referenced: ["D:/project/desktop/crates/acp/src/lib.rs"],
        },
        hasNavigation: true,
        cwd: "D:/project/desktop/.data/worktrees/f06fdb43-1297-4ba3-9143-a7a95ee85b0b",
      }),
    ).toEqual({ kind: "none" });
  });

  it("does not open Files for a Markdown href that only suffix-matches an outside-cwd path", () => {
    expect(
      classifyChatCandidate({
        source: "href",
        raw: "crates/acp/src/lib.rs",
        index: {
          edited: [],
          referenced: ["D:/project/desktop/crates/acp/src/lib.rs"],
        },
        hasNavigation: true,
        cwd: "D:/project/desktop/.data/worktrees/f06fdb43-1297-4ba3-9143-a7a95ee85b0b",
      }),
    ).toEqual({ kind: "none" });
  });

  it("does not link an absolute Markdown href outside the task cwd", () => {
    expect(
      classifyChatCandidate({
        source: "href",
        raw: "C:/other/config.toml",
        index,
        hasNavigation: true,
        cwd: "C:/repo",
      }),
    ).toEqual({ kind: "none" });
  });

  it.each(["../outside.txt", "%2e%2e/outside.txt", "src/../../outside.txt"])(
    "rejects parent traversal before Files or OS navigation: %s",
    (raw) => {
      expect(
        classifyChatCandidate({
          source: "href",
          raw,
          index,
          hasNavigation: true,
          cwd: "C:/repo",
        }),
      ).toEqual({ kind: "none" });
    },
  );
});

describe("unindexed assistant references", () => {
  const classify = (raw: string) =>
    classifyChatCandidate({
      raw,
      source: "inline-code",
      hasNavigation: true,
      canOpenDocument: true,
      cwd: "C:/repo",
      index: { edited: [], referenced: [] },
    });
  it.each([
    "logs/server.log.1",
    "man/ora.1",
    "drafts/active/2433.html",
    "README.md",
    "C:\\repo\\新建\\报告.pdf",
    "file:///C:/repo/New%20Folder/a.md",
  ])("opens %s without tool use", (raw) =>
    expect(classify(raw)).toMatchObject({ kind: "files" }),
  );
  it.each(["./scripts/bootstrap", "./x"])(
    "keeps explicit relative paths %s",
    (raw) => expect(classify(raw)).toMatchObject({ kind: "artifact" }),
  );
  it("retains line citations", () =>
    expect(classify("docs/notes.md (lines 4-8)")).toMatchObject({
      kind: "files",
      line: 4,
      endLine: 8,
    }));
  it.each([
    "file://server/share/a.txt",
    "//server/share/a.txt",
    "C:/repo/../outside.md",
    "data:text/plain,foo",
    "javascript:alert(1)",
    "git diff src/app.ts",
    "foo.bar",
    "1.2.0",
    "读/写",
    "和/或",
    "通过/失败",
    "TCP/IP",
    "I/O",
    "N/A",
    "and/or",
    "client/server",
    "24/7",
    "3/5",
    "2026/12/30",
    "MB/s",
    "origin/main",
    "application/json",
    "Node.js",
    "./configure --help",
    "./gradlew build",
    "Next.js",
    "Vue.js",
    "1.5/2.5",
    "release/v1.2",
    "v1.2/v1.3",
    "feature/foo",
    "@scope/pkg",
    "s/a/b/g",
    "$HOME/a",
    "~/x/y",
    "javascript:12",
    "data:3",
    "src/*.ts",
  ])("rejects %s", (raw) => expect(classify(raw)).toEqual({ kind: "none" }));
});

it.each(["href", "inline-code"] as const)(
  "preserves bare line citations for %s",
  (source) => {
    const input = {
      source,
      raw: "README.md:12:3",
      hasNavigation: true,
      index: { edited: [], referenced: [] },
    };
    expect(classifyChatCandidate(input)).toMatchObject({
      kind: "files",
      line: 12,
      column: 3,
    });
    expect(
      classifyChatCandidate({
        ...input,
        index: { edited: ["README.md"], referenced: [] },
      }),
    ).toMatchObject({ kind: "diff", line: 12, column: 3 });
    expect(
      classifyChatCandidate({
        ...input,
        raw: "D:/outside/src/main.rs",
        canOpenDocument: true,
        index: { edited: ["src/main.rs"], referenced: [] },
      }),
    ).toEqual({ kind: "none" });
  },
);

describe("files on a server whose names differ only in case", () => {
  const onServer = (raw: string, index: SessionArtifactIndex) =>
    classifyChatCandidate({
      source: "inline-code",
      raw,
      index,
      hasNavigation: true,
      cwd: "/data/app",
      onServer: true,
    });

  it.each([
    [["src/Foo.ts", "src/foo.ts"]],
    [["src/foo.ts", "src/Foo.ts"]],
    [["/data/app/src/Foo.ts", "/data/app/src/foo.ts"]],
  ])("finds each by path, name and suffix among %j", (referenced) => {
    const index = { edited: [], referenced };
    for (const path of ["src/Foo.ts", "src/foo.ts"]) {
      const name = path.slice("src/".length);
      for (const raw of [path, name, `/data/app/${path}`, `./${path}`]) {
        expect(onServer(raw, index)).toMatchObject({ kind: "files", path });
      }
    }
    const nested = {
      edited: [],
      referenced: referenced.map((path) => path.replace("src/", "web/src/")),
    };
    for (const path of ["src/Foo.ts", "src/foo.ts"]) {
      expect(onServer(path, nested)).toMatchObject({ path: `web/${path}` });
    }
  });

  it("does not open another file for a name that is not there", () => {
    const index = { edited: ["src/Foo.ts"], referenced: ["docs/README.md"] };
    expect(onServer("src/foo.ts", index)).toMatchObject({
      kind: "files",
      path: "src/foo.ts",
    });
    // On this computer the same name is the known file, whatever its case.
    expect(onServer("readme.md", index)).toMatchObject({ path: "readme.md" });
    expect(
      classifyChatCandidate({
        source: "inline-code",
        raw: "readme.md",
        index,
        hasNavigation: true,
        cwd: "C:/repo",
      }),
    ).toMatchObject({ path: "docs/README.md" });
  });
});

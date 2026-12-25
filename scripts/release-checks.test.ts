import assert from "node:assert/strict";
import path from "node:path";
import {
  checkPullRequest,
  checkRelease,
  pendingCommits,
} from "./release-checks.ts";
import { parseReleaseCoverage } from "./release-coverage.ts";
import { stableVersionOfTag } from "./release-history.ts";
import {
  bundleReleaseNotes,
  parseReleaseNote,
  selectManifestNotes,
} from "./release-notes.ts";
import { releaseNote, withTempDirectory } from "./test-support.ts";

type Files = Record<string, unknown>;

/** A disposable repository with only what the checks read: commits, tags and notes. */
class Repository {
  /** Fixes the time of new commits, because Git orders ambiguous merge bases by it. */
  date?: string;

  constructor(readonly root: string) {}

  /** Runs Git without the developer's configuration and returns its output. */
  async git(...args: string[]): Promise<string> {
    const output = await new Deno.Command("git", {
      args: ["-C", this.root, ...args],
      env: {
        GIT_CONFIG_GLOBAL: "/dev/null",
        GIT_CONFIG_NOSYSTEM: "1",
        GIT_AUTHOR_NAME: "Test",
        GIT_AUTHOR_EMAIL: "test@example.invalid",
        GIT_COMMITTER_NAME: "Test",
        GIT_COMMITTER_EMAIL: "test@example.invalid",
        ...(this.date && { GIT_COMMITTER_DATE: this.date }),
      },
    }).output();
    if (!output.success) {
      throw new Error(new TextDecoder().decode(output.stderr));
    }
    return new TextDecoder().decode(output.stdout).trim();
  }

  /** Commits files on the current branch, as a direct push or a squash merge would. */
  async commit(subject: string, files: Files = { [subject]: "" }) {
    for (const [name, content] of Object.entries(files)) {
      const file = path.join(this.root, name);
      await Deno.mkdir(path.dirname(file), { recursive: true });
      await Deno.writeTextFile(
        file,
        typeof content === "string" ? content : JSON.stringify(content),
      );
    }
    await this.git("add", "--all");
    await this.git("commit", "--quiet", "-m", subject);
    return await this.git("rev-parse", "HEAD");
  }

  /** Commits on a side branch and merges it, returning the merge and the branch commit. */
  async mergeBranch(subject: string, files?: Files) {
    await this.git("switch", "--quiet", "-c", subject);
    const branch = await this.commit(`${subject} work`, files);
    await this.git("switch", "--quiet", "main");
    await this.git("merge", "--quiet", "--no-ff", "-m", subject, subject);
    return { merge: await this.git("rev-parse", "HEAD"), branch };
  }
}

const noteFile = (version: string) => ({
  [`release-notes/${version}.json`]: releaseNote(version),
});
const listFile = (list: unknown, version = "0.10.0") => ({
  [`release-notes/coverage/${version}.json`]: list,
});
const coverage = (through: string, commits: unknown[]) => ({
  schema: 1,
  version: "0.10.0",
  through,
  commits,
});
const omitted = (commit: string) => ({ commit, omit: "tests only" });

/**
 * Builds the history after v0.9.0: its tag sits off main like the real one, then a merge, a squash and a
 * direct push enter main, and a branch for the notes of 0.10.0 starts from there.
 */
async function withHistory(
  run: (
    repository: Repository,
    commits: { merge: string; branch: string; squash: string; push: string },
  ) => Promise<void>,
): Promise<void> {
  await withTempDirectory(async (root) => {
    const repository = new Repository(root);
    await repository.git("init", "--quiet", "-b", "main");
    await repository.commit("v0.7.0", noteFile("0.7.0"));
    await repository.git("tag", "-a", "v0.7.0", "-m", "v0.7.0");
    await repository.commit("last change of 0.9.0");
    await repository.git("switch", "--quiet", "-c", "tagged");
    await repository.commit("notes only on the tag", noteFile("0.9.0"));
    await repository.git("tag", "v0.9.0");
    await repository.git("switch", "--quiet", "main");
    await repository.commit("backfill", noteFile("0.9.0"));
    const { merge, branch } = await repository.mergeBranch("merge");
    const squash = await repository.commit("squash (#2)");
    const push = await repository.commit("push");
    await repository.git("switch", "--quiet", "-c", "notes");
    await run(repository, { merge, branch, squash, push });
  });
}

/** Merges the notes branch and returns the commit that a release would tag. */
async function mergeNotes(repository: Repository): Promise<string> {
  await repository.git("switch", "--quiet", "main");
  await repository.git("merge", "--quiet", "--no-ff", "-m", "notes", "notes");
  return await repository.git("rev-parse", "HEAD");
}

const checkBranch = ({ root }: Repository) =>
  checkPullRequest(root, "main", "HEAD");
const release = ({ root }: Repository, tag = "v0.10.0") =>
  checkRelease(root, tag, "main");

Deno.test("a covered version passes both checks", async () => {
  await withHistory(async (repository, { merge, squash, push }) => {
    const pending = await pendingCommits(repository.root, "0.10.0", "main");
    assert.deepEqual(
      pending.map(({ commit }) => commit),
      [merge, squash, push],
    );
    await repository.commit("notes", {
      ...noteFile("0.10.0"),
      ...listFile(
        coverage(push, [
          { commit: merge, pr: 1, entries: [1] },
          omitted(squash),
          omitted(push),
        ]),
      ),
    });
    assert.deepEqual(
      await pendingCommits(repository.root, "0.10.0", "main"),
      [],
    );
    assert.deepEqual(await checkBranch(repository), ["0.10.0"]);
    await mergeNotes(repository);
    assert.equal(await release(repository), "0.10.0");
    await repository.git("tag", "-a", "v0.10.0", "-m", "v0.10.0");
    assert.equal(await release(repository), "0.10.0");

    // Neither the app nor the update manifest may carry the list.
    const shipped = JSON.stringify([
      await bundleReleaseNotes(repository.root),
      await selectManifestNotes(repository.root, "0.10.0"),
    ]);
    assert.doesNotMatch(shipped, /through|commit|omit/);
  });
});

Deno.test("a list that does not match main fails both checks", async () => {
  await withHistory(async (repository, { merge, branch, squash, push }) => {
    const all = [omitted(merge), omitted(squash), omitted(push)];
    const lists: [unknown, RegExp][] = [
      [coverage(push, []), new RegExp(`${merge}[^]*${squash}[^]*${push}`)],
      [coverage(push, [all[0], all[2]]), new RegExp(`unaccounted: ${squash}`)],
      [coverage(push, all.slice(0, 2)), new RegExp(`unaccounted: ${push}`)],
      [
        coverage(push, [...all, omitted(branch)]),
        new RegExp(`main .*${branch}`),
      ],
      [coverage(branch, all), /through .* is not a first-parent commit/],
      [coverage(push, [...all, all[0]]), new RegExp(`repeats ${merge}`)],
      [undefined, /requires release-notes\/coverage\/0\.10\.0\.json/],
    ];
    const start = await repository.git("rev-parse", "HEAD");
    for (const [list, expected] of lists) {
      await repository.git("switch", "--quiet", "-C", "notes", start);
      await repository.commit("notes", {
        ...noteFile("0.10.0"),
        ...(list === undefined ? {} : listFile(list)),
      });
      await assert.rejects(checkBranch(repository), expected);
      await mergeNotes(repository);
      await assert.rejects(release(repository), expected);
      await repository.git("reset", "--quiet", "--hard", start);
    }
  });
});

Deno.test(
  "a pull request answers for the main it has synced, a release for all",
  async () => {
    await withHistory(async (repository, { merge, squash, push }) => {
      const upTo = (through: string, ...commits: string[]) =>
        listFile(coverage(through, commits.map(omitted)));
      // The branch already contains push, so stopping before it must show at once.
      await repository.commit("notes", {
        ...noteFile("0.10.0"),
        ...upTo(squash, merge, squash),
      });
      await assert.rejects(checkBranch(repository), /is older than/);
      await repository.commit("fix", upTo(push, merge, squash, push));

      await repository.git("switch", "--quiet", "main");
      // Being older than the notes, it becomes the merge base that hides them after the sync below.
      repository.date = "2020-01-01T00:00:00Z";
      const later = await repository.commit("later");
      repository.date = undefined;
      await repository.git("switch", "--quiet", "notes");
      assert.deepEqual(await checkBranch(repository), ["0.10.0"]);
      await mergeNotes(repository);
      await assert.rejects(
        release(repository),
        new RegExp(`merged after through: ${later} later`),
      );

      await repository.git("switch", "--quiet", "notes");
      await repository.git("merge", "--quiet", "--no-ff", "-m", "sync", later);
      await assert.rejects(checkBranch(repository), /is older than/);
      await repository.commit("through", upTo(later, merge, squash, push));
      await assert.rejects(
        checkBranch(repository),
        new RegExp(`unaccounted: ${later}`),
      );
      await repository.commit("done", upTo(later, merge, squash, push, later));
      assert.deepEqual(await checkBranch(repository), ["0.10.0"]);
      await mergeNotes(repository);
      assert.equal(await release(repository), "0.10.0");
    });
  },
);

Deno.test("a commit listed after through is open everywhere", async () => {
  await withHistory(async (repository, { merge, squash, push }) => {
    const list = coverage(squash, [merge, squash, push].map(omitted));
    await repository.commit("notes", {
      ...noteFile("0.10.0"),
      ...listFile(list),
    });
    const pending = await pendingCommits(repository.root, "0.10.0", "main");
    assert.deepEqual(
      pending.map(({ commit }) => commit),
      [push],
    );
    await mergeNotes(repository);
    await assert.rejects(
      release(repository),
      new RegExp(`merged after through: ${push}`),
    );
  });
});

Deno.test(
  "notes whose Release text would be cut fail both checks",
  async () => {
    await withHistory(async (repository, { merge, squash, push }) => {
      const entry = {
        category: "fix",
        "zh-CN": "@".repeat(500),
        "en-US": "@".repeat(500),
      };
      await repository.commit("notes", {
        "release-notes/0.10.0.json": {
          ...releaseNote("0.10.0"),
          entries: Array.from({ length: 50 }, () => entry),
        },
        ...listFile(coverage(push, [merge, squash, push].map(omitted))),
      });
      await assert.rejects(checkBranch(repository), /shorten its notes/);
      await mergeNotes(repository);
      await assert.rejects(release(repository), /shorten its notes/);
    });
  },
);

Deno.test("only commits that change nothing but notes are exempt", async () => {
  await withHistory(async (repository) => {
    await repository.git("switch", "--quiet", "main");
    const text = (word: string) => ({ "release-notes/README.md": word });
    await repository.commit("squashed notes", text("a"));
    await repository.mergeBranch("merged-notes", text("b"));
    const { merge } = await repository.mergeBranch("mixed", {
      ...text("c"),
      code: "",
    });
    const pending = await pendingCommits(repository.root, "0.10.0", "main");
    assert.equal(pending.length, 4);
    assert.equal(pending.at(-1)?.commit, merge);
  });
});

Deno.test("published and older versions keep their range closed", async () => {
  await withHistory(async (repository, { push }) => {
    await repository.commit("backfill", noteFile("0.8.0"));
    assert.deepEqual(await checkBranch(repository), []);

    await repository.git("tag", "v0.10.0", push);
    await repository.commit("correct", noteFile("0.10.0"));
    await assert.rejects(checkBranch(repository), /requires .*coverage/);
    // An empty list would be incomplete for an upcoming version.
    await repository.commit("with list", listFile(coverage(push, [])));
    assert.deepEqual(await checkBranch(repository), []);
  });
});

Deno.test("a stable release needs a mainline commit and its tag", async () => {
  await withHistory(async (repository, { merge, branch }) => {
    // The notes of these versions exist, so only the position decides.
    await repository.git("switch", "--quiet", "--detach", "v0.9.0");
    await assert.rejects(
      release(repository, "v0.9.0"),
      /not a first-parent commit of main/,
    );
    await repository.git("switch", "--quiet", "--detach", branch);
    await assert.rejects(
      release(repository),
      /not a first-parent commit of main/,
    );
    await repository.git("tag", "v0.9.1", merge);
    await repository.git("switch", "--quiet", "main");
    await assert.rejects(
      release(repository, "v0.9.1"),
      new RegExp(`v0\\.9\\.1 points at ${merge}`),
    );
    // Prereleases stay unaffected, wherever they are built.
    await repository.git("switch", "--quiet", "--detach", branch);
    assert.equal(await release(repository, "v0.10.0-rc.1"), undefined);
  });
});

Deno.test(
  "a stable release needs the notes of every tag since v0.7.0",
  async () => {
    await withHistory(async (repository) => {
      await repository.git("tag", "v0.6.0", "v0.7.0^{}");
      await repository.git("tag", "v0.8.0", "v0.7.0^{}");
      await repository.git("switch", "--quiet", "main");
      await assert.rejects(release(repository), (error: Error) => {
        assert.match(error.message, /missing release-notes\/0\.8\.0\.json/);
        assert.match(error.message, /missing release-notes\/0\.10\.0\.json/);
        assert.doesNotMatch(error.message, /0\.6\.0|0\.7\.0|0\.9\.0/);
        return true;
      });
    });
  },
);

Deno.test("uncommitted notes do not make a release pass", async () => {
  await withHistory(async (repository) => {
    await repository.git("switch", "--quiet", "main");
    await Deno.writeTextFile(
      path.join(repository.root, "release-notes/0.10.0.json"),
      JSON.stringify(releaseNote("0.10.0")),
    );
    await assert.rejects(
      release(repository),
      /differs from the checked-out commit/,
    );
  });
});

Deno.test(
  "a shallow clone is rejected instead of passing a short range",
  async () => {
    await withHistory(async (repository) => {
      await withTempDirectory(async (parent) => {
        const clone = path.join(parent, "clone");
        await repository.git(
          "clone",
          "--quiet",
          "--depth=1",
          "--branch=main",
          `file://${repository.root}`,
          clone,
        );
        await assert.rejects(
          checkRelease(clone, "v0.10.0", "HEAD"),
          /full Git history/,
        );
      });
    });
  },
);

Deno.test("only canonical release tags are accepted", () => {
  assert.equal(stableVersionOfTag("v0.10.0"), "0.10.0");
  assert.equal(stableVersionOfTag("v0.10.0-rc.1"), undefined);
  for (const tag of [
    "0.10.0",
    "v0.10.0+yellow",
    "v0.10.0-rc.1+yellow",
    "v0.10",
    "v00.1.0",
    "v0.10.0-",
    "v0.10.0\n",
    "main",
    "",
  ]) {
    assert.throws(() => stableVersionOfTag(tag), /must look like/);
  }
});

const sha = "a".repeat(40);
const note = parseReleaseNote(
  "0.10.0.json",
  JSON.stringify(releaseNote("0.10.0")),
);
const invalidLists: [string, unknown, RegExp][] = [
  ["broken JSON", "{", /invalid JSON/],
  ["another schema", { ...coverage(sha, []), schema: 2 }, /schema must be 1/],
  [
    "another version",
    { ...coverage(sha, []), version: "0.10.1" },
    /version must be 0\.10\.0/,
  ],
  ["no through", { ...coverage(sha, []), through: undefined }, /through must/],
  ["a short through", coverage("aaaaaaa", []), /through must be a full/],
  ["an unknown field", { ...coverage(sha, []), note: 1 }, /unknown fields/],
  ["no commits", { ...coverage(sha, []), commits: undefined }, /an array/],
  ...(
    [
      ["a short commit", { commit: "aaaaaaa", omit: "x" }, /full commit SHA/],
      ["a bad pull request", { ...omitted(sha), pr: "1" }, /pull request/],
      ["no answer", { commit: sha }, /either entries or omit/],
      ["two answers", { ...omitted(sha), entries: [1] }, /either entries/],
      ["a blank reason", { commit: sha, omit: " " }, /must give a reason/],
      ["empty entries", { commit: sha, entries: [] }, /from 1 to 1/],
      ["entry 0", { commit: sha, entries: [0] }, /from 1 to 1/],
      ["a missing entry", { commit: sha, entries: [2] }, /from 1 to 1/],
      ["a repeated entry", { commit: sha, entries: [1, 1] }, /different/],
    ] as [string, unknown, RegExp][]
  ).map(([label, commit, expected]): [string, unknown, RegExp] => [
    label,
    coverage(sha, [commit]),
    expected,
  ]),
];
for (const [label, content, expected] of invalidLists) {
  Deno.test(`a coverage list with ${label} is rejected`, () => {
    const text =
      typeof content === "string" ? content : JSON.stringify(content);
    assert.throws(
      () => parseReleaseCoverage("0.10.0.json", text, note),
      expected,
    );
  });
}

Deno.test("a coverage list needs its notes", () => {
  assert.throws(
    () =>
      parseReleaseCoverage(
        "0.10.0.json",
        JSON.stringify(coverage(sha, [])),
        undefined,
      ),
    /requires release-notes\/0\.10\.0\.json/,
  );
});

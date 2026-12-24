import assert from "node:assert/strict";
import path from "node:path";
import { remoteTagCommit, type Run, saveDraft } from "./release-draft.ts";
import {
  commitAll,
  git,
  releaseNote,
  withTempDirectory,
} from "./test-support.ts";

const built = "a".repeat(40);
const other = "b".repeat(40);

interface Write {
  args: string[];
  input?: string;
}

/** Runs a save against a fake GitHub that keeps one tag, and records what changed it. */
async function save(
  tag: string,
  {
    release,
    remoteTag,
    pushedMeanwhile,
    denied = false,
  }: {
    release?: { draft: boolean; target: string };
    remoteTag?: string;
    /** A commit that someone pushes the tag at right after it was found missing. */
    pushedMeanwhile?: string;
    denied?: boolean;
  },
): Promise<Write[]> {
  const writes: Write[] = [];
  let tagged = remoteTag;
  const run: Run = (program, args, input) => {
    if (program === "git") {
      const found = tagged;
      tagged ??= pushedMeanwhile;
      return Promise.resolve(
        found === undefined ? "" : `${found}\trefs/tags/${tag}\n`,
      );
    }
    if (args[1] === "--paginate") {
      return Promise.resolve(
        release === undefined ? "" : JSON.stringify({ id: 7, ...release }),
      );
    }
    if (args[1]?.endsWith("/git/refs")) {
      // GitHub answers 422 when the ref exists.
      if (denied || tagged !== undefined) {
        return Promise.reject(new Error("HTTP 4xx"));
      }
      tagged = args.at(-1)?.replace("sha=", "");
    }
    writes.push({ args, input });
    return Promise.resolve("");
  };
  await withTempDirectory(async (root) => {
    await Deno.mkdir(path.join(root, "release-notes"));
    await Deno.mkdir(path.join(root, "bundles/nsis"), { recursive: true });
    await Deno.writeTextFile(path.join(root, "bundles/nsis/Ora.exe"), "");
    await Deno.writeTextFile(
      path.join(root, "release-notes/0.10.0.json"),
      JSON.stringify(releaseNote("0.10.0")),
    );
    const directory = "bundles";
    try {
      await saveDraft({ root, tag, commit: built, directory, run });
    } catch (error) {
      assert.deepEqual(writes, [], "a refused save must not change anything");
      throw error;
    }
  });
  return writes;
}

Deno.test(
  "a new draft gets its text, its commit and every package",
  async () => {
    const [create, ...rest] = await save("v0.10.0", { remoteTag: built });
    assert.deepEqual(rest, []);
    assert.deepEqual(create.args.slice(0, 4), [
      "release",
      "create",
      "v0.10.0",
      "--draft",
    ]);
    assert.equal(create.args[create.args.indexOf("--target") + 1], built);
    assert.match(create.args.at(-1) ?? "", /bundles[\\/]nsis[\\/]Ora\.exe$/);
    assert.match(create.input ?? "", /Sample entry/);

    const [prerelease] = await save("v0.10.0-rc.1", { remoteTag: built });
    assert.equal(prerelease.input, "");
  },
);

Deno.test("a missing tag is created before the draft", async () => {
  const [tag, create, ...rest] = await save("v0.10.0", {});
  assert.deepEqual(rest, []);
  assert.deepEqual(tag.args, [
    "api",
    "repos/{owner}/{repo}/git/refs",
    "-f",
    "ref=refs/tags/v0.10.0",
    "-f",
    `sha=${built}`,
  ]);
  assert.equal(create.args[1], "create");
});

Deno.test("a tag that wins the race decides whether to go on", async () => {
  await assert.rejects(
    save("v0.10.0", { pushedMeanwhile: other }),
    /points at b+, but the packages were built from a+/,
  );
  const [create] = await save("v0.10.0", { pushedMeanwhile: built });
  assert.equal(create.args[1], "create");
  await assert.rejects(
    save("v0.10.0", { denied: true }),
    /Could not create v0\.10\.0 at a+; push the tag/,
  );
});

// The state is only known from before the write, so a draft may have been published since. Leaving the
// text out of every command is what protects it.
Deno.test("a rerun never writes the text of an existing Release", async () => {
  for (const draft of [true, false]) {
    const writes = await save("v0.10.0", {
      release: { draft, target: built },
      remoteTag: built,
    });
    assert.equal(writes.length, 1);
    assert.deepEqual(writes[0].args.slice(0, 3), [
      "release",
      "upload",
      "v0.10.0",
    ]);
    assert.equal(writes[0].input, undefined);
  }
});

Deno.test("a draft of another commit is left as it was", async () => {
  const release = { draft: true, target: other };
  for (const remoteTag of [undefined, built]) {
    await assert.rejects(
      save("v0.10.0", { release, remoteTag }),
      /was created for b+, but this run built a+; delete the draft/,
    );
  }
  // The draft is the right one for its tag, so nobody may be told to delete it.
  await assert.rejects(
    save("v0.10.0", { release, remoteTag: other }),
    /points at b+/,
  );
});

Deno.test(
  "a tag pushed elsewhere during the build stops the save",
  async () => {
    // The check before the build passed because the tag did not exist then.
    await assert.rejects(save("v0.10.0", { remoteTag: other }), /points at b+/);
    for (const draft of [true, false]) {
      await assert.rejects(
        save("v0.10.0", {
          release: { draft, target: built },
          remoteTag: other,
        }),
        /points at b+/,
      );
    }
  },
);

Deno.test("the remote tag is resolved to its commit", async () => {
  await withTempDirectory(async (root) => {
    const remote = path.join(root, "remote");
    await Deno.mkdir(remote);
    await Deno.writeTextFile(path.join(remote, "file"), "");
    await commitAll(remote);
    const run: Run = async (program, args) => {
      const output = await new Deno.Command(program, {
        args: args.map((arg) => (arg === "origin" ? remote : arg)),
      }).output();
      assert.ok(output.success);
      return new TextDecoder().decode(output.stdout);
    };
    const head = (await run("git", ["-C", remote, "rev-parse", "HEAD"])).trim();
    assert.equal(await remoteTagCommit(run, "v0.10.0"), undefined);
    await git(remote, ["tag", "v0.10.0"]);
    await git(remote, [
      ...["-c", "user.name=Test", "-c", "user.email=test@example.invalid"],
      ...["tag", "-a", "v0.11.0", "-m", "annotated"],
    ]);
    assert.equal(await remoteTagCommit(run, "v0.10.0"), head);
    assert.equal(await remoteTagCommit(run, "v0.11.0"), head);
  });
});

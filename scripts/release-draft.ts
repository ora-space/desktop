// Saves built packages in a draft GitHub Release. People publish it by hand, possibly while this runs, so
// nothing here may depend on a Release still being a draft.
import { execFile } from "node:child_process";
import { readdir } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { releaseBodyOf } from "./release-body.ts";
import { stableVersionOfTag } from "./release-history.ts";
import { readReleaseNotes } from "./release-notes.ts";

/** Runs a program with optional standard input and returns its output; tests replace it. */
export type Run = (
  program: "gh" | "git",
  args: string[],
  input?: string,
) => Promise<string>;

/** Runs the installed program in the released checkout, whose origin and credentials it uses. */
function runIn(root: string): Run {
  return async (program, args, input) => {
    const pending = promisify(execFile)(program, args, {
      cwd: root,
      maxBuffer: 64 * 1024 * 1024,
    });
    pending.child.stdin?.end(input ?? "");
    return (await pending).stdout;
  };
}

/** Throws if the tag exists on the remote and does not point at the built commit. */
export async function requireRemoteTagAt(
  run: Run,
  tag: string,
  commit: string,
): Promise<void> {
  const ref = `refs/tags/${tag}`;
  const refs = (await run("git", ["ls-remote", "origin", ref, `${ref}^{}`]))
    .split("\n")
    .filter(Boolean)
    .map((line) => line.split("\t"));
  // An annotated tag is listed twice; the peeled line names the commit.
  const found = refs.find(([, name]) => name.endsWith("^{}")) ?? refs[0];
  if (found !== undefined && found[0] !== commit) {
    throw new Error(
      `${tag} now points at ${found[0]}, but the packages were built from ${commit}`,
    );
  }
}

interface ExistingRelease {
  id: number;
  draft: boolean;
  target: string;
}

/** Finds the Release of a tag, including drafts, which GitHub does not return by tag. */
async function findRelease(
  run: Run,
  tag: string,
): Promise<ExistingRelease | undefined> {
  const output = await run("gh", [
    "api",
    "--paginate",
    "repos/{owner}/{repo}/releases?per_page=100",
    "--jq",
    `.[] | select(.tag_name == ${JSON.stringify(tag)}) | {id, draft, target: .target_commitish}`,
  ]);
  const releases = output
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line) as ExistingRelease);
  if (releases.length > 1) {
    throw new Error(
      `${tag} has ${releases.length} Releases; delete the extras`,
    );
  }
  return releases[0];
}

/** Lists the files below a directory. */
async function filesBelow(directory: string): Promise<string[]> {
  const entries = await readdir(directory, {
    recursive: true,
    withFileTypes: true,
  });
  return entries
    .filter((entry) => entry.isFile())
    .map((entry) => path.join(entry.parentPath, entry.name))
    .sort();
}

/**
 * Creates the draft of a tag with its text and packages, or replaces the packages of an existing Release.
 * The text is only ever written on creation: GitHub has no conditional update, so writing it to a draft
 * could overwrite a Release that was published a moment earlier.
 */
export async function saveDraft({
  root,
  tag,
  commit,
  directory,
  run = runIn(root),
}: {
  root: string;
  tag: string;
  commit: string;
  directory: string;
  run?: Run;
}): Promise<void> {
  const version = stableVersionOfTag(tag);
  const files = await filesBelow(path.resolve(root, directory));
  if (files.length === 0) throw new Error(`${directory} has no packages`);
  const existing = await findRelease(run, tag);

  if (existing === undefined) {
    // Prereleases have no text of their own.
    const body =
      version === undefined
        ? ""
        : releaseBodyOf(await readReleaseNotes(root), version);
    // The build takes long enough for someone to push the tag at another commit.
    await requireRemoteTagAt(run, tag, commit);
    // Without a target, publishing would create a missing tag on whatever main is by then.
    const target = ["--target", commit];
    await run(
      "gh",
      ["release", "create", tag, "--draft", "--title", tag, ...target]
        .concat("--notes-file", "-", "--")
        .concat(files),
      body,
    );
    console.log(`Created the draft Release of ${tag}`);
    return;
  }

  // Checked before each write, so that a refused rerun leaves the draft as it was.
  await requireRemoteTagAt(run, tag, commit);
  if (existing.draft && existing.target !== commit) {
    const release = `repos/{owner}/{repo}/releases/${existing.id}`;
    const target = `target_commitish=${commit}`;
    await run("gh", ["api", "--method", "PATCH", release, "-f", target]);
    await requireRemoteTagAt(run, tag, commit);
  }
  await run("gh", ["release", "upload", tag, "--clobber", "--", ...files]);
  console.log(
    `Replaced the packages of the existing Release of ${tag}. Its text was kept; delete a draft before a rerun to generate it again.`,
  );
}

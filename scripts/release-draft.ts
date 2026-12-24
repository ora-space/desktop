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

/** Returns the commit that a tag points at on the remote, or undefined when there is no such tag. */
export async function remoteTagCommit(
  run: Run,
  tag: string,
): Promise<string | undefined> {
  const ref = `refs/tags/${tag}`;
  const refs = (await run("git", ["ls-remote", "origin", ref, `${ref}^{}`]))
    .split("\n")
    .filter(Boolean)
    .map((line) => line.split("\t"));
  // An annotated tag is listed twice; the peeled line names the commit.
  return (refs.find(([, name]) => name.endsWith("^{}")) ?? refs[0])?.[0];
}

/** Throws if a tag points at another commit than the one that was built. */
function requireBuiltCommit(
  tag: string,
  tagged: string | undefined,
  commit: string,
): void {
  if (tagged !== undefined && tagged !== commit) {
    throw new Error(
      `${tag} points at ${tagged}, but the packages were built from ${commit}`,
    );
  }
}

/**
 * Makes sure that the tag exists and points at the built commit. GitHub would create a missing tag only on
 * publishing, and until then anyone could push it elsewhere without the draft noticing. Creating a ref
 * fails when it exists, so of two that race for the name only one wins.
 */
async function bindTag(run: Run, tag: string, commit: string): Promise<void> {
  let tagged = await remoteTagCommit(run, tag);
  if (tagged === undefined) {
    const fields = ["-f", `ref=refs/tags/${tag}`, "-f", `sha=${commit}`];
    try {
      await run("gh", ["api", "repos/{owner}/{repo}/git/refs", ...fields]);
      return;
    } catch (cause) {
      tagged = await remoteTagCommit(run, tag);
      if (tagged === undefined) {
        throw new Error(
          `Could not create ${tag} at ${commit}; push the tag and run again`,
          { cause },
        );
      }
    }
  }
  requireBuiltCommit(tag, tagged, commit);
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
  // Prereleases have no text of their own. Read before the first write, because it may be refused.
  const body =
    version === undefined
      ? ""
      : releaseBodyOf(await readReleaseNotes(root), version);
  const existing = await findRelease(run, tag);

  // The text and packages of a draft belong to its commit, and a failed upload would leave a mix of both.
  if (existing?.draft && existing.target !== commit) {
    // Reported first, since deleting the draft would not help while the tag belongs to its commit.
    requireBuiltCommit(tag, await remoteTagCommit(run, tag), commit);
    throw new Error(
      `The draft Release of ${tag} was created for ${existing.target}, but this run built ${commit}; delete the draft and run again`,
    );
  }
  await bindTag(run, tag, commit);

  if (existing === undefined) {
    // The target is recorded so that a rerun can tell which commit the draft belongs to.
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
  await run("gh", ["release", "upload", tag, "--clobber", "--", ...files]);
  console.log(
    `Replaced the packages of the existing Release of ${tag}. Its text was kept.`,
  );
}

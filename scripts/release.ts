// Command line of the release checks; see docs/development/releasing.md.
import process from "node:process";
import { fileURLToPath } from "node:url";
import { releaseBody } from "./release-body.ts";
import {
  checkPullRequest,
  checkRelease,
  pendingCommits,
} from "./release-checks.ts";
import { stableVersionOfTag } from "./release-history.ts";
import { readReleaseNotes } from "./release-notes.ts";

const usage = `Usage:
  release.ts pending <version> <main>     list commits that the notes do not account for yet
  release.ts check-pr <main> <branch>     check the versions whose notes a branch changes
  release.ts check-release <tag> <main>   check that the checked-out commit may be released
  release.ts body <tag>                   print the GitHub Release text; nothing for a prerelease`;

/** Runs one command against the repository that contains this script. */
async function main([command, ...args]: string[]): Promise<void> {
  const root = fileURLToPath(new URL("..", import.meta.url));
  const [first, second] = args;
  const expected = command === "body" ? 1 : 2;
  if (args.length !== expected || args.some((value) => value === "")) {
    throw new Error(usage);
  }
  switch (command) {
    case "pending": {
      const commits = await pendingCommits(root, first, second);
      for (const { commit, subject } of commits) {
        console.log(`${commit} ${subject}`);
      }
      console.error(
        `${commits.length} commits are not accounted for in ${first}`,
      );
      return;
    }
    case "check-pr": {
      const versions = await checkPullRequest(root, first, second);
      console.log(
        versions.length === 0
          ? "No upcoming version changed; only the file format was checked"
          : `Every commit is accounted for in ${versions.join(", ")}`,
      );
      return;
    }
    case "check-release": {
      const version = await checkRelease(root, first, second);
      console.log(
        version === undefined
          ? `${first} is a prerelease and needs no release check`
          : `${version} may be released from this commit`,
      );
      return;
    }
    case "body": {
      const version = stableVersionOfTag(first);
      if (version === undefined) return;
      const note = (await readReleaseNotes(root)).find(
        (candidate) => candidate.version === version,
      );
      if (note === undefined) throw new Error(`${version} has no notes`);
      process.stdout.write(releaseBody(note));
      return;
    }
    default:
      throw new Error(usage);
  }
}

if (import.meta.main) {
  try {
    await main(process.argv.slice(2));
  } catch (error) {
    console.error((error as Error).message);
    process.exitCode = 1;
  }
}

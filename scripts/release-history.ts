// The Git history that release checks compare against. It reads only the local repository, so the same
// rules hold in CI and on a developer's machine without access to GitHub.
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import {
  compareStableVersions,
  RELEASE_NOTES_DIRECTORY,
} from "./release-notes.ts";

export interface MainlineCommit {
  commit: string;
  subject: string;
  /** Notes-only commits need no answer; otherwise a list would have to name the commit that adds it. */
  notesOnly: boolean;
}

const stableTagPattern = /^v((?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){2})$/;
const prereleaseTagPattern =
  /^v(?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){2}-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*$/;

/** Returns the stable version of a tag, or undefined for a prerelease; other spellings are errors. */
export function stableVersionOfTag(tag: string): string | undefined {
  const stable = stableTagPattern.exec(tag);
  if (stable) return stable[1];
  if (prereleaseTagPattern.test(tag)) return undefined;
  // Packaging also accepts 0.10.0 and v0.10.0+build, which would ship a stable version unchecked.
  throw new Error(
    `The release tag must look like v0.10.0 or v0.10.0-rc.1, not ${JSON.stringify(tag)}`,
  );
}

/** Reads one repository; every method throws when Git cannot answer. */
export class ReleaseHistory {
  constructor(private readonly root: string) {}

  private async git(...args: string[]): Promise<string> {
    const { stdout } = await promisify(execFile)(
      "git",
      ["-C", this.root, "-c", "core.quotePath=false", ...args],
      { maxBuffer: 256 * 1024 * 1024 },
    );
    return stdout;
  }

  /** Rejects a shallow clone, whose missing commits would look like a complete, shorter range. */
  async requireFullHistory(): Promise<void> {
    const shallow = await this.git("rev-parse", "--is-shallow-repository");
    if (shallow.trim() !== "false") {
      throw new Error("Release checks need the full Git history and all tags");
    }
  }

  /** Resolves a revision to its commit, so an annotated tag compares equal to what it points at. */
  async commitOf(revision: string): Promise<string> {
    const args = ["rev-parse", "--verify", "--end-of-options"];
    return (await this.git(...args, `${revision}^{commit}`)).trim();
  }

  /** Lists stable versions by tag, oldest first. */
  async stableVersions(): Promise<string[]> {
    return (await this.git("tag", "--list", "v*"))
      .split("\n")
      .flatMap((tag) => stableTagPattern.exec(tag)?.[1] ?? [])
      .sort(compareStableVersions);
  }

  /** Lists the states main has been in, newest first. Commits of merged branches are not among them. */
  async mainline(main: string): Promise<string[]> {
    const output = await this.git("rev-list", "--first-parent", main);
    return output.split("\n").filter(Boolean);
  }

  /** Returns the newest mainline commit that a branch already contains. */
  async syncedMain(main: string, branch: string): Promise<string> {
    const mainline = await this.mainline(main);
    const args = ["rev-list", "--first-parent", main, `^${branch}`];
    const behind = (await this.git(...args)).split("\n").filter(Boolean);
    const synced = mainline[behind.length];
    if (synced === undefined) {
      throw new Error("The branch shares no history with main");
    }
    return synced;
  }

  /**
   * Lists the mainline commits up to one, oldest first, that a previous tag does not contain. The tag may
   * itself be off the mainline, as v0.9.0 is.
   */
  async commitsAfter(
    previousTag: string,
    end: string,
  ): Promise<MainlineCommit[]> {
    const output = await this.git(
      "log",
      "--first-parent",
      // Merges list no files by default; their change to main is the one against the first parent.
      "--diff-merges=first-parent",
      "--no-renames",
      "--reverse",
      "--name-only",
      "--format=%x01%H%x02%s%x02",
      end,
      `^${previousTag}`,
      "--",
    );
    return output
      .split("\x01")
      .slice(1)
      .map((record) => {
        const [commit, subject, names] = record.split("\x02");
        const files = names.split("\n").filter(Boolean);
        return {
          commit,
          subject,
          notesOnly:
            files.length > 0 &&
            files.every((file) =>
              file.startsWith(`${RELEASE_NOTES_DIRECTORY}/`),
            ),
        };
      });
  }

  /**
   * Lists the files in which a branch differs from the main it has synced. A merge base would be ambiguous
   * once the branch and main have merged each other, and could hide a change.
   */
  async changedFiles(synced: string, branch: string): Promise<string[]> {
    const args = ["diff", "--no-renames", "--name-only", synced, branch, "--"];
    return (await this.git(...args)).split("\n").filter(Boolean);
  }
}

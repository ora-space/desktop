// Decides whether a stable version may be released, and whether a pull request accounts for its commits.
import { releaseBodyOf } from "./release-body.ts";
import {
  needsCoverage,
  readReleaseCoverage,
  RELEASE_COVERAGE_DIRECTORY,
  type ReleaseCoverage,
} from "./release-coverage.ts";
import {
  type MainlineCommit,
  ReleaseHistory,
  stableVersionOfTag,
} from "./release-history.ts";
import {
  compareStableVersions,
  readReleaseNotes,
  RELEASE_NOTES_DIRECTORY,
  requireCommittedReleaseNotes,
} from "./release-notes.ts";

/** The first version whose notes had to exist before its release. */
const FIRST_VERSION_WITH_NOTES = "0.7.0";

const describe = ({ commit, subject }: MainlineCommit) =>
  `${commit} ${subject}`;

/** Finds the version a release follows; a tag for the version itself does not count. */
function previousStable(versions: string[], version: string): string {
  const previous = versions
    .filter((candidate) => compareStableVersions(candidate, version) < 0)
    .at(-1);
  if (previous === undefined) {
    throw new Error(`No stable tag precedes ${version}`);
  }
  return previous;
}

/** Fails with every problem at once, so that one run is enough to complete a list. */
function requireNone(title: string, problems: string[]): void {
  if (problems.length > 0) {
    throw new Error(
      [title, ...problems.map((problem) => `- ${problem}`)].join("\n"),
    );
  }
}

/** What a list leaves open in a range of main; the release check and the local command both use it. */
interface OpenCommits {
  /** Commits up to through that the list does not name. */
  unaccounted: MainlineCommit[];
  /** Commits after through, which count as unreviewed even when the list names them. */
  afterThrough: MainlineCommit[];
  /** Listed commits that do not belong to the reviewed range. */
  unexpected: string[];
}

/** Compares a list with the commits that main gained between the previous version and an end. */
async function openCommits(
  history: ReleaseHistory,
  previousTag: string,
  list: ReleaseCoverage | undefined,
  end: string,
): Promise<OpenCommits> {
  const range = await history.commitsAfter(previousTag, end);
  if (list === undefined) {
    return {
      unaccounted: range.filter(({ notesOnly }) => !notesOnly),
      afterThrough: [],
      unexpected: [],
    };
  }
  const reviewed = await history.commitsAfter(previousTag, list.through);
  const expected = new Set(reviewed.map(({ commit }) => commit));
  const listed = new Set(list.commits.map(({ commit }) => commit));
  const open = range.filter(
    ({ commit, notesOnly }) =>
      !notesOnly && !(expected.has(commit) && listed.has(commit)),
  );
  return {
    unaccounted: open.filter(({ commit }) => expected.has(commit)),
    afterThrough: open.filter(({ commit }) => !expected.has(commit)),
    unexpected: [...listed].filter((commit) => !expected.has(commit)),
  };
}

/** Words the differences so that each names its commit. */
function coverageProblems(open: OpenCommits): string[] {
  return [
    ...open.unaccounted.map((commit) => `unaccounted: ${describe(commit)}`),
    ...open.afterThrough.map(
      (commit) => `merged after through: ${describe(commit)}`,
    ),
    ...open.unexpected.map(
      (commit) =>
        `not a commit of main between the previous version and through: ${commit}`,
    ),
  ];
}

/** Returns the list of a version, or explains which file is missing. */
function requireList(
  lists: Map<string, ReleaseCoverage>,
  version: string,
): ReleaseCoverage {
  const list = lists.get(version);
  if (list === undefined) {
    throw new Error(
      `${version} requires ${RELEASE_COVERAGE_DIRECTORY}/${version}.json`,
    );
  }
  return list;
}

/**
 * Throws unless the checked-out commit may be released under the tag. Returns the checked version, or
 * undefined for a prerelease, which these rules do not cover.
 */
export async function checkRelease(
  root: string,
  tag: string,
  main: string,
): Promise<string | undefined> {
  const version = stableVersionOfTag(tag);
  if (version === undefined) return undefined;
  const history = new ReleaseHistory(root);
  await history.requireFullHistory();

  const head = await history.commitOf("HEAD");
  const versions = await history.stableVersions();
  // A manual run builds the ref it was started on, which need not be what an existing tag points at.
  if (versions.includes(version)) {
    const tagged = await history.commitOf(`refs/tags/${tag}`);
    if (tagged !== head) {
      throw new Error(
        `${tag} points at ${tagged}, but this run builds ${head}`,
      );
    }
  }
  const mainline = await history.mainline(main);
  const position = mainline.indexOf(head);
  if (position < 0) {
    throw new Error(
      `${head} is not a first-parent commit of main. Merge the release notes into main and tag a commit there.`,
    );
  }

  // The rules are about the commit, so files that only exist locally must not make it pass.
  await requireCommittedReleaseNotes(root);
  const notes = await readReleaseNotes(root);
  const noted = new Set(notes.map((note) => note.version));
  requireNone(
    `The history of ${version} is incomplete:`,
    [...new Set([...versions, version])]
      .filter(
        (candidate) =>
          compareStableVersions(candidate, FIRST_VERSION_WITH_NOTES) >= 0 &&
          compareStableVersions(candidate, version) <= 0 &&
          !noted.has(candidate),
      )
      .map((missing) => `missing ${RELEASE_NOTES_DIRECTORY}/${missing}.json`),
  );
  // Throws when GitHub could not show the whole text, before anything is built for it.
  releaseBodyOf(notes, version);
  if (!needsCoverage(version)) return version;

  const list = requireList(await readReleaseCoverage(root, notes), version);
  const end = mainline.indexOf(list.through);
  if (end < position) {
    throw new Error(
      `through (${list.through}) is not a first-parent commit of main up to ${head}`,
    );
  }
  const previous = `refs/tags/v${previousStable(versions, version)}`;
  requireNone(
    `The release notes of ${version} do not cover this commit:`,
    coverageProblems(await openCommits(history, previous, list, head)),
  );
  return version;
}

/**
 * Throws unless every version whose notes or list a branch changes is accounted for, as far as the branch
 * has synced main. Later commits are left to the release check, so an open pull request does not go stale
 * with every merge. Returns the versions whose range was checked.
 */
export async function checkPullRequest(
  root: string,
  main: string,
  branch: string,
): Promise<string[]> {
  const history = new ReleaseHistory(root);
  await history.requireFullHistory();
  const synced = await history.syncedMain(main, branch);
  const changed = new Set(
    (await history.changedFiles(synced, branch)).flatMap(
      (file) =>
        /^release-notes\/(?:coverage\/)?(\d+\.\d+\.\d+)\.json$/.exec(
          file,
        )?.[1] ?? [],
    ),
  );
  const notes = await readReleaseNotes(root);
  const lists = await readReleaseCoverage(root, notes);
  const versions = await history.stableVersions();
  const checked: string[] = [];
  for (const { version } of notes) {
    if (!changed.has(version) || !needsCoverage(version)) continue;
    const list = requireList(lists, version);
    // Correcting released notes must not reopen the range that was reviewed for the release.
    if (versions.includes(version)) continue;
    releaseBodyOf(notes, version);

    const mainline = await history.mainline(main);
    const end = mainline.indexOf(list.through);
    if (end < 0) {
      throw new Error(
        `through (${list.through}) is not a first-parent commit of main`,
      );
    }
    if (end > mainline.indexOf(synced)) {
      throw new Error(
        `through (${list.through}) is older than ${synced}, which this branch already contains`,
      );
    }
    const previous = `refs/tags/v${previousStable(versions, version)}`;
    requireNone(
      `${RELEASE_COVERAGE_DIRECTORY}/${version}.json is incomplete:`,
      coverageProblems(
        await openCommits(history, previous, list, list.through),
      ),
    );
    checked.push(version);
  }
  return checked;
}

/** Lists the commits up to main that the next version does not account for yet. */
export async function pendingCommits(
  root: string,
  version: string,
  main: string,
): Promise<MainlineCommit[]> {
  if (stableVersionOfTag(`v${version}`) === undefined) {
    throw new Error("Name a stable version such as 0.10.0");
  }
  const history = new ReleaseHistory(root);
  await history.requireFullHistory();
  const lists = await readReleaseCoverage(root, await readReleaseNotes(root));
  const list = lists.get(version);
  if (
    list !== undefined &&
    !(await history.mainline(main)).includes(list.through)
  ) {
    throw new Error(
      `through (${list.through}) is not a first-parent commit of main`,
    );
  }
  const previous = previousStable(await history.stableVersions(), version);
  const { unaccounted, afterThrough } = await openCommits(
    history,
    `refs/tags/v${previous}`,
    list,
    main,
  );
  return [...unaccounted, ...afterThrough];
}

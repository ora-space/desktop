// A coverage list accounts for every mainline commit of a stable version: which notes entries describe
// it, or why users need not know. Reviewers and CI read it; it never ships with the app.
import { readdir, readFile } from "node:fs/promises";
import path from "node:path";
import {
  compareStableVersions,
  RELEASE_NOTES_DIRECTORY,
  type ReleaseNote,
} from "./release-notes.ts";

export const RELEASE_COVERAGE_DIRECTORY = `${RELEASE_NOTES_DIRECTORY}/coverage`;
/** The last version released without a list; it and earlier versions never need one. */
export const LAST_VERSION_WITHOUT_COVERAGE = "0.9.0";

/** Where one mainline commit went: into numbered entries, or nowhere for a stated reason. */
export type CoveredCommit = { commit: string; pr?: number } & (
  { entries: number[] } | { omit: string }
);

export interface ReleaseCoverage {
  schema: 1;
  version: string;
  /** The last mainline commit that was reviewed, kept apart from the list so that an omission shows. */
  through: string;
  commits: CoveredCommit[];
}

const commitPattern = /^[0-9a-f]{40}$/;

/** Tells whether a stable version must account for its commits. */
export function needsCoverage(version: string): boolean {
  return compareStableVersions(version, LAST_VERSION_WITHOUT_COVERAGE) > 0;
}

/** Parses the list of one version against its notes, or throws an error that names the violated rule. */
export function parseReleaseCoverage(
  fileName: string,
  text: string,
  note: ReleaseNote | undefined,
): ReleaseCoverage {
  const reject = (reason: string): never => {
    throw new Error(`${RELEASE_COVERAGE_DIRECTORY}/${fileName}: ${reason}`);
  };
  const requireObject = (
    value: unknown,
    allowed: readonly string[],
    label: string,
  ): Record<string, unknown> => {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
      return reject(`${label} must be an object`);
    }
    const unknown = Object.keys(value).filter((key) => !allowed.includes(key));
    if (unknown.length > 0) {
      reject(`${label} has unknown fields: ${unknown.join(", ")}`);
    }
    return value as Record<string, unknown>;
  };
  const requireCommit = (value: unknown, label: string): string =>
    typeof value === "string" && commitPattern.test(value)
      ? value
      : reject(`${label} must be a full commit SHA`);

  let json: unknown;
  try {
    json = JSON.parse(text);
  } catch (error) {
    return reject(`invalid JSON (${(error as Error).message})`);
  }
  const document = requireObject(
    json,
    ["schema", "version", "through", "commits"],
    "the document",
  );
  if (document.schema !== 1) return reject("schema must be 1");
  if (note === undefined) {
    return reject(`requires ${RELEASE_NOTES_DIRECTORY}/${fileName}`);
  }
  if (document.version !== note.version) {
    return reject(`version must be ${note.version}`);
  }
  const through = requireCommit(document.through, "through");
  if (!Array.isArray(document.commits)) {
    return reject("commits must be an array");
  }
  const seen = new Set<string>();
  const commits = document.commits.map((item, index): CoveredCommit => {
    const at = `commits[${index}]`;
    const fields = requireObject(item, ["commit", "pr", "entries", "omit"], at);
    const commit = requireCommit(fields.commit, `${at}.commit`);
    if (seen.has(commit)) return reject(`${at} repeats ${commit}`);
    seen.add(commit);
    const { pr, entries, omit } = fields;
    if (pr !== undefined && !(Number.isSafeInteger(pr) && Number(pr) > 0)) {
      return reject(`${at}.pr must be a pull request number`);
    }
    const source = pr === undefined ? { commit } : { commit, pr: Number(pr) };
    // Neither or both would leave it unclear where the commit went.
    if ((entries === undefined) === (omit === undefined)) {
      return reject(`${at} (${commit}) must have either entries or omit`);
    }
    if (omit !== undefined) {
      return typeof omit === "string" && omit.trim() !== ""
        ? { ...source, omit }
        : reject(`${at}.omit (${commit}) must give a reason`);
    }
    const count = note.entries.length;
    // An empty list would pass as an answer without giving one.
    if (
      !Array.isArray(entries) ||
      entries.length === 0 ||
      new Set(entries).size !== entries.length ||
      !entries.every((n) => Number.isInteger(n) && n >= 1 && n <= count)
    ) {
      return reject(
        `${at}.entries (${commit}) must list different entry numbers from 1 to ${count}`,
      );
    }
    return { ...source, entries };
  });
  return { schema: 1, version: note.version, through, commits };
}

/** Reads and validates every list; each must belong to a notes file. */
export async function readReleaseCoverage(
  root: string,
  notes: ReleaseNote[],
): Promise<Map<string, ReleaseCoverage>> {
  const directory = path.join(root, RELEASE_COVERAGE_DIRECTORY);
  const files = await readdir(directory, { withFileTypes: true }).catch(
    (error) => {
      if (error.code === "ENOENT") return [];
      throw error;
    },
  );
  const lists = new Map<string, ReleaseCoverage>();
  for (const file of files) {
    if (!file.isFile() || !file.name.endsWith(".json")) {
      throw new Error(
        `${RELEASE_COVERAGE_DIRECTORY}/${file.name}: must be a <version>.json file`,
      );
    }
    const note = notes.find(({ version }) => `${version}.json` === file.name);
    const text = await readFile(path.join(directory, file.name), "utf8");
    const list = parseReleaseCoverage(file.name, text, note);
    lists.set(list.version, list);
  }
  return lists;
}

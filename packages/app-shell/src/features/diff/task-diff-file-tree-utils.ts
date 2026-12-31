import {
  isAbsoluteWorkspacePath,
  normalizeDiffPath,
} from "../../lib/workspace-path";
import type { FileData } from "react-diff-view";

export type DiffFileTreeNode =
  | {
      kind: "directory";
      name: string;
      path: string;
      children: DiffFileTreeNode[];
    }
  | {
      kind: "file";
      name: string;
      path: string;
      file: FileData;
    };

interface MutableDirectory {
  name: string;
  path: string;
  directories: Map<string, MutableDirectory>;
  files: DiffFileTreeNode[];
}

/** Groups parsed patch files by path while keeping directories before files. */
export function buildDiffFileTree(files: FileData[]): DiffFileTreeNode[] {
  const root: MutableDirectory = {
    name: "",
    path: "",
    directories: new Map(),
    files: [],
  };

  for (const file of files) {
    const path = diffFilePath(file);
    const parts = path.split("/").filter(Boolean);
    const fileName = parts.pop() ?? path;
    let directory = root;

    for (const part of parts) {
      const childPath =
        directory.path === "" ? part : `${directory.path}/${part}`;
      let child = directory.directories.get(part);
      if (child === undefined) {
        child = {
          name: part,
          path: childPath,
          directories: new Map(),
          files: [],
        };
        directory.directories.set(part, child);
      }
      directory = child;
    }

    directory.files.push({ kind: "file", name: fileName, path, file });
  }

  return finalizeDirectory(root);
}

/** Chooses the user-facing path for added, deleted, and renamed files. */
export function diffFilePath(file: FileData): string {
  return file.type === "delete" ? file.oldPath : file.newPath;
}

/** Resolve once for selection and highlights. Absolute ACP paths may have
 * an unknown checkout prefix. Prefer the longest matching Git path there,
 * and never guess between equally good candidates. */
export function requestedDiffFile<T extends { oldPath: string | null }>(
  files: readonly T[],
  request: string,
  pathOf: (file: T) => string,
): T | undefined {
  const target = normalizeDiffPath(request);
  const folded = target.toLowerCase();
  const absolute = isAbsoluteWorkspacePath(request);
  let best: T | undefined;
  let bestScore = 0;
  for (const file of files) {
    const current = pathOf(file);
    if (current === target && !absolute) return file;
    for (const candidate of [current, file.oldPath]) {
      if (!candidate || candidate === "/dev/null") continue;
      const path = candidate.toLowerCase();
      if (
        absolute
          ? !folded.endsWith("/" + path) && folded !== path
          : folded !== path
      )
        continue;
      const exactCase =
        target === candidate || target.endsWith("/" + candidate);
      const score =
        path.length * 4 + Number(exactCase) * 2 + Number(candidate === current);
      if (score > bestScore) {
        bestScore = score;
        best = file;
      } else if (score === bestScore && file !== best) {
        best = undefined;
      }
    }
  }
  return best;
}

/** Filters changed files case-insensitively against their complete display paths. */
export function filterDiffFiles(files: FileData[], filter: string): FileData[] {
  const normalizedFilter = filter.trim().toLocaleLowerCase();
  if (normalizedFilter === "") return files;
  return files.filter((file) =>
    diffFilePath(file).toLocaleLowerCase().includes(normalizedFilter),
  );
}

/** Converts the mutable build structure into stable alphabetically sorted nodes. */
function finalizeDirectory(directory: MutableDirectory): DiffFileTreeNode[] {
  const directories = [...directory.directories.values()]
    .sort((left, right) => left.name.localeCompare(right.name))
    .map((child): DiffFileTreeNode => ({
      kind: "directory",
      name: child.name,
      path: child.path,
      children: finalizeDirectory(child),
    }));
  const files = [...directory.files].sort((left, right) =>
    left.name.localeCompare(right.name),
  );
  return [...directories, ...files];
}

import { displayPath } from "../turn-diff-files";
import {
  comparablePath,
  isAbsoluteWorkspacePath,
  joinOsAbsolutePath,
  normalizeDiffPath,
  pathsMatchForWorkspace,
  stripTaskCwdPrefix,
} from "../../../lib/workspace-path";
import type { SessionArtifactIndex } from "./artifact-index";
import {
  isLikelyFileArtifactPath,
  isPathLikeToken,
  parseChatHref,
  parsePathCandidate,
} from "./parse";
import { cachePerPathCase } from "./path-case";

export type ChatLinkClassification =
  | { kind: "none" }
  | { kind: "web"; href: string }
  | {
      kind: "diff" | "files" | "directory" | "artifact" | "document";
      path: string;
      line: number | undefined;
      /** Inclusive end of a cited line range; omitted for a single-line jump. */
      endLine: number | undefined;
      column: number | undefined;
      displayPath: string;
    };

export interface ClassifyChatCandidateInput {
  source: "inline-code" | "href";
  raw: string;
  index: SessionArtifactIndex;
  hasNavigation: boolean;
  canOpenDocument?: boolean;
  cwd?: string | null;
  /** The project is on a server: `cwd` is a directory there and its paths are case-sensitive. */
  onServer?: boolean;
}

interface PathCollectionLookup {
  exact: Map<string, string>;
  basenames: Map<string, string[]>;
}

const pathCollectionCache = cachePerPathCase<string[], PathCollectionLookup>();
/** Last path segment after slash normalization, used for unique bare-filename hits. */
function basename(path: string): string {
  return normalizeDiffPath(path).split("/").at(-1) ?? "";
}

/** Keep rooted and relative paths distinct even when their segments match. */
function exactKey(path: string, matchCase: boolean): string {
  return comparablePath(
    displayPath(path)
      .replaceAll("\\", "/")
      .replace(/^\.\//, "")
      .replace(/\/+$/, ""),
    matchCase,
  );
}

/** Builds exact and basename indexes once for each immutable artifact array. */
export function* preparePathLookup(entries: string[], matchCase = false) {
  const cache = pathCollectionCache(matchCase);
  const cached = cache.get(entries);
  if (cached !== undefined) return cached;
  const exact = new Map<string, string>();
  const basenames = new Map<string, string[]>();
  let count = 0;
  for (const entry of entries) {
    if (++count % 256 === 0) yield;
    exact.set(exactKey(entry, matchCase), entry);
    const name = comparablePath(basename(entry), matchCase);
    const hits = basenames.get(name) ?? [];
    hits.push(entry);
    basenames.set(name, hits);
  }
  const lookup = { exact, basenames };
  cache.set(entries, lookup);
  return lookup;
}

/** Small or synchronous callers finish immediately. Bulk loads prefill this cache in slices. */
function pathCollectionLookup(
  entries: string[],
  matchCase: boolean,
): PathCollectionLookup {
  const cached = pathCollectionCache(matchCase).get(entries);
  if (cached) return cached;
  const builder = preparePathLookup(entries, matchCase);
  for (;;) {
    const result = builder.next();
    if (result.done) return result.value;
  }
}

/** Reuse the same normalized file names for Markdown and bare-name disambiguation. */
export function hasFileBasename(
  index: SessionArtifactIndex,
  name: string,
  matchCase = false,
): boolean {
  const target = comparablePath(name, matchCase);
  return (
    pathCollectionLookup(index.edited, matchCase).basenames.has(target) ||
    pathCollectionLookup(index.referenced, matchCase).basenames.has(target)
  );
}

/** Match either spelling of the same checkout file before trying suffixes. */
function exactHit(
  path: string,
  entries: string[],
  cwd?: string | null,
  matchCase = false,
): string | undefined {
  const { exact } = pathCollectionLookup(entries, matchCase);
  const direct = exact.get(exactKey(path, matchCase));
  if (direct !== undefined || !cwd) return direct;
  const alternate = isAbsoluteWorkspacePath(path)
    ? toNavigationPath(path, cwd, matchCase)
    : joinOsAbsolutePath(path, cwd);
  return alternate ? exact.get(exactKey(alternate, matchCase)) : undefined;
}

/**
 * Resolves a typed path against one index collection. Bare filenames skip exact
 * equality so a root `README.md` cannot hide another `…/README.md`.
 */
export function matchIndexPath(
  candidate: string,
  entries: string[],
  cwd?: string | null,
  matchCase = false,
): string | null {
  const normalized = normalizeDiffPath(displayPath(candidate)).replace(
    /\/+$/,
    "",
  );
  if (!normalized.includes("/")) {
    const target = comparablePath(normalized, matchCase);
    const hits =
      pathCollectionLookup(entries, matchCase).basenames.get(target) ?? [];
    if (hits.length <= 1) return hits[0] ?? null;
    // One listing reaches the index twice: qualified with its listing root from
    // the visible output, and bare from `rawOutput`. Both name the same entry,
    // so the workspace-root form wins instead of the pair cancelling out.
    // /repo and repo have equal depth but distinct checkout targets.
    return (
      uniqueShallowestHit(hits, matchCase) ??
      exactHit(candidate, entries, null, matchCase) ??
      null
    );
  }

  const exact = exactHit(candidate, entries, cwd, matchCase);
  if (exact !== undefined) return exact;

  // An absolute candidate already identifies a specific file. A suffix
  // could point at a different file nested below the checkout.
  if (cwd && isAbsoluteWorkspacePath(candidate)) return null;
  const suffixHits = entries.filter((entry) => {
    // A relative token must not match across the checkout boundary. For
    // instance, repo/src/x under /repo is not the tool path /repo/src/x.
    if (cwd && isAbsoluteWorkspacePath(entry)) {
      const relative = toNavigationPath(entry, cwd, matchCase);
      if (relative !== null)
        return comparablePath(relative, matchCase).endsWith(
          "/" + comparablePath(normalized, matchCase),
        );
    }
    return pathsMatchForWorkspace(entry, normalized, matchCase);
  });
  return suffixHits.length === 1 ? suffixHits[0]! : null;
}

/**
 * Bare filenames must be unique across edited and referenced together, except a
 * workspace-root file (README.md) may win over nested copies of the same name.
 */
function uniqueBasenameHit(
  candidate: string,
  index: SessionArtifactIndex,
  cwd?: string | null,
  matchCase = false,
): string | null {
  const target = comparablePath(
    normalizeDiffPath(displayPath(candidate)),
    matchCase,
  );
  if (target.includes("/") || target === "") return null;
  const hits = [
    ...(pathCollectionLookup(index.edited, matchCase).basenames.get(target) ??
      []),
    ...(pathCollectionLookup(index.referenced, matchCase).basenames.get(
      target,
    ) ?? []),
  ];
  if (hits.length <= 1) return hits[0] ?? null;

  const relativeRoots = hits.filter((hit) => {
    const relative = toNavigationPath(hit, cwd, matchCase);
    return relative !== null && comparablePath(relative, matchCase) === target;
  });
  if (relativeRoots.length === 1) return relativeRoots[0]!;
  return uniqueShallowestHit(hits, matchCase);
}

/**
 * When several files share a basename, prefer the unique ancestor whose parent
 * directory prefixes every other hit (workspace-root README.md over nested copies).
 */
function uniqueShallowestHit(
  hits: string[],
  matchCase: boolean,
): string | null {
  const roots = hits.filter((hit) => {
    const normalizedHit = comparablePath(
      normalizeDiffPath(displayPath(hit)),
      matchCase,
    );
    const dir = parentDir(normalizedHit);
    return hits.every((other) => {
      const normalizedOther = comparablePath(
        normalizeDiffPath(displayPath(other)),
        matchCase,
      );
      if (normalizedOther === normalizedHit) return true;
      if (dir === "") return true;
      return normalizedOther.startsWith(`${dir}/`);
    });
  });
  return roots.length === 1 ? roots[0]! : null;
}

/** Parent directory after slash normalization, or empty for a bare filename. */
function parentDir(path: string): string {
  const slash = path.lastIndexOf("/");
  return slash === -1 ? "" : path.slice(0, slash);
}

/**
 * Converts an index hit (which may still be absolute) into the workspace-relative
 * path Files and Diff accept. Returns null when the hit is outside the task cwd
 * so a suffix match cannot open a different relative file inside the worktree.
 */
export function toNavigationPath(
  storedPath: string,
  cwd: string | null | undefined,
  matchCase = false,
): string | null {
  const normalized = normalizeDiffPath(displayPath(storedPath));
  if (normalized.split("/").includes("..")) return null;
  // Relative hits can start with a directory named after the checkout.
  if (
    !isAbsoluteWorkspacePath(storedPath) &&
    !isAbsoluteWorkspacePath(normalized)
  )
    return normalized;
  if (!cwd) return null;
  const stripped =
    stripTaskCwdPrefix(storedPath, cwd, matchCase) ??
    stripTaskCwdPrefix(normalized, cwd, matchCase);
  return stripped && !isAbsoluteWorkspacePath(stripped) ? stripped : null;
}

/** Classifies one inline-code token or Markdown href against the session artifact index. */
export function classifyChatCandidate(
  input: ClassifyChatCandidateInput,
): ChatLinkClassification {
  const href = parseChatHref(input.raw);
  if (href.kind === "web") return href;
  if (!input.hasNavigation) return { kind: "none" };

  if (
    href.kind === "inert" &&
    /^(?:[a-z][a-z0-9+.-]*:|[\\/]{2})/i.test(input.raw.trim())
  )
    return { kind: "none" };
  if (input.source === "href") {
    const parsed = href;
    if (parsed.kind === "inert") return { kind: "none" };
    return classifyFileCandidate(
      parsed.path,
      parsed.line,
      parsed.endLine,
      parsed.column,
      input,
      true,
    );
  }

  const parsed = href.kind === "file" ? href : parsePathCandidate(input.raw);
  const isIndexed = (entries: string[] | undefined) =>
    matchIndexPath(parsed.path, entries ?? [], null, input.onServer) !== null;
  if (
    !isPathLikeToken(input.raw) &&
    !isIndexed(input.index.directories) &&
    !isIndexed(input.index.unknown) &&
    !isIndexed(input.index.edited) &&
    !isIndexed(input.index.referenced)
  ) {
    return { kind: "none" };
  }
  return classifyFileCandidate(
    parsed.path,
    parsed.line,
    parsed.endLine,
    parsed.column,
    input,
    false,
  );
}

/** Routes a file candidate to Diff, Files, or none. Href misses still attempt Files. */
function classifyFileCandidate(
  path: string,
  line: number | undefined,
  endLine: number | undefined,
  column: number | undefined,
  input: ClassifyChatCandidateInput,
  hrefMissOpensFiles: boolean,
): ChatLinkClassification {
  if (/^\/[a-z]:[\\/]/i.test(path)) path = path.slice(1);
  const local = path.replaceAll("\\", "/");
  if (
    local.startsWith("//") ||
    local.split("/").includes("..") ||
    /["<>|]/.test(path) ||
    Array.from(path).some((char) => char.charCodeAt(0) < 32) ||
    local.replace(/^[a-z]:\//i, "").includes(":")
  )
    return { kind: "none" };
  // Absolute citations must be resolved before suffix matching: an external
  // report may share its entire relative name with an edited workspace file.
  if (
    isAbsoluteWorkspacePath(path) &&
    (!input.cwd || stripTaskCwdPrefix(path, input.cwd, input.onServer) === null)
  ) {
    if (
      input.cwd &&
      input.canOpenDocument &&
      !input.onServer &&
      /^[a-z]:\//i.test(local) &&
      !/[*?]/.test(path)
    ) {
      return {
        kind: "document",
        path,
        displayPath: path,
        line,
        endLine,
        column,
      };
    }
    return { kind: "none" };
  }
  const normalized = normalizeDiffPath(displayPath(path));
  const fileHit = normalized.includes("/")
    ? (exactHit(path, input.index.edited, input.cwd, input.onServer) ??
      exactHit(path, input.index.referenced, input.cwd, input.onServer) ??
      matchIndexPath(path, input.index.edited, input.cwd, input.onServer) ??
      matchIndexPath(path, input.index.referenced, input.cwd, input.onServer))
    : uniqueBasenameHit(path, input.index, input.cwd, input.onServer);
  if (fileHit !== null) {
    const matchCase = input.onServer ?? false;
    const kind = pathCollectionLookup(input.index.edited, matchCase).exact.has(
      exactKey(fileHit, matchCase),
    )
      ? "diff"
      : "files";
    return navigationClassification(
      kind,
      fileHit,
      line,
      endLine,
      column,
      input,
    );
  }

  const directoryHit = matchIndexPath(
    path,
    input.index.directories ?? [],
    input.cwd,
    input.onServer,
  );
  if (directoryHit !== null) {
    return navigationClassification(
      "directory",
      directoryHit,
      /*line*/ undefined,
      /*endLine*/ undefined,
      /*column*/ undefined,
      input,
    );
  }

  const unknownHit = matchIndexPath(
    path,
    input.index.unknown ?? [],
    input.cwd,
    input.onServer,
  );
  if (unknownHit !== null) {
    return navigationClassification(
      "artifact",
      unknownHit,
      line,
      endLine,
      column,
      input,
    );
  }

  if (!hrefMissOpensFiles) {
    // No tool evidence: require a concrete path, not a command, API symbol or version.
    const explicitRelative = /^\.[\\/]/.test(input.raw.trimStart());
    const qualified = normalized.includes("/") || explicitRelative;
    if (!qualified && hasFileBasename(input.index, normalized, input.onServer))
      return { kind: "none" };
    if (
      (explicitRelative &&
        (/\s--?[a-z]/i.test(path) ||
          /^(?:gradlew|mvnw|configure|make|npm|yarn|pnpm)\s/i.test(path))) ||
      (!explicitRelative && /^(?:node|next|vue)\.js$/i.test(path)) ||
      (qualified &&
        !isAbsoluteWorkspacePath(path) &&
        !explicitRelative &&
        !local.endsWith("/") &&
        (!isLikelyFileArtifactPath(path) ||
          /(?:^|\/)v?\d+(?:\.\d+)+$/i.test(local))) ||
      /[*?<>|"]/.test(path) ||
      path.replace(/^[a-z]:[\\/]/i, "").includes(":") ||
      /^[^/\\]*\s+[^/\\]*[\\/]/.test(path) ||
      (!qualified &&
        !/^(?:makefile|dockerfile|license|notice|copying|changelog|[\w.-]+\.(?:md|txt|tsx?|jsx?|html?|json|ya?ml|css|csv|log|rs|py|toml|pdf|docx?|xlsx?|pptx?|png|jpe?g|svg|gif|webp|xml|sh|go|java|cpp|sql|vue|lock))$/i.test(
          path,
        ))
    )
      return { kind: "none" };
  }
  const explicitDirectory = /[\\/]$/.test(path);
  // Bare names such as `packages` are not files; guessing Files here opens a
  // missing-path viewer for tokens the workspace cannot read.
  if (
    !explicitDirectory &&
    !/^\.[\\/]/.test(input.raw.trimStart()) &&
    !isLikelyFileArtifactPath(path) &&
    !path.includes("/") &&
    !path.includes("\\")
  ) {
    return { kind: "none" };
  }
  return navigationClassification(
    explicitDirectory
      ? "directory"
      : !hrefMissOpensFiles && !isLikelyFileArtifactPath(path)
        ? "artifact"
        : "files",
    path,
    line,
    endLine,
    column,
    input,
  );
}

/** Drops candidates whose stored path cannot be opened as a worktree-relative file. */
function navigationClassification(
  kind: "diff" | "files" | "directory" | "artifact",
  storedPath: string,
  line: number | undefined,
  endLine: number | undefined,
  column: number | undefined,
  input: ClassifyChatCandidateInput,
): ChatLinkClassification {
  const rootDirectory =
    kind === "directory" &&
    isAbsoluteWorkspacePath(storedPath) &&
    input.cwd !== null &&
    input.cwd !== undefined &&
    stripTaskCwdPrefix(storedPath, input.cwd, input.onServer) === "";
  const navigationPath = rootDirectory
    ? ""
    : toNavigationPath(storedPath, input.cwd, input.onServer);
  if (navigationPath === null) return { kind: "none" };
  return {
    kind,
    path: navigationPath,
    line,
    endLine,
    column,
    displayPath: storedPath,
  };
}

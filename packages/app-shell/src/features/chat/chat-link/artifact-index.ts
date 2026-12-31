import type { ChatToolCall, ChatTurn } from "@ora/chat";
import { displayPath } from "../turn-diff-files";
import {
  comparablePath,
  isAbsoluteWorkspacePath,
  normalizeDiffPath,
} from "../../../lib/workspace-path";
import { isLikelyFileArtifactPath, looksLikeGlobPattern } from "./parse";
import { cachePerPathCase } from "./path-case";
import { collectToolOutputArtifacts } from "./tool-output-paths";

export interface SessionArtifactIndex {
  edited: string[];
  referenced: string[];
  directories?: string[];
  unknown?: string[];
}

export interface TurnArtifactCacheEntry {
  edited: string[];
  referenced: string[];
  directories?: string[];
  unknown?: string[];
  source?: ChatTurn;
  toolSources?: ChatToolCall[];
  cumulative?: SessionArtifactIndex;
  cumulativeParent?: TurnArtifactCacheEntry | null;
}

/** Stores one path after worktree-prefix stripping and slash normalization. */
function storedArtifactPath(path: string): string {
  // normalizeDiffPath removes a leading slash. Keep a POSIX root until the
  // checkout is known, so /repo/src and repo/src remain distinct entries.
  const displayed = displayPath(path);
  return isAbsoluteWorkspacePath(displayed)
    ? displayed.replaceAll("\\", "/")
    : normalizeDiffPath(displayed);
}

/** True when a tool path should enter the referenced set (files, not search roots). */
function isIndexableReferencedPath(path: string | null): path is string {
  return path !== null && isLikelyFileArtifactPath(path);
}

/** Narrows unknown provider payloads before reading their fields. */
function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Returns the first string value used by one of the supported provider field names. */
function stringField(
  value: Record<string, unknown>,
  fieldNames: string[],
): string | null {
  for (const fieldName of fieldNames) {
    const field = value[fieldName];
    if (typeof field === "string") return field;
  }
  return null;
}

/**
 * Path-only fallback matching collectTurnDiffFiles: edit tools that wrote content
 * but never received an ACP diff still count as edited artifacts.
 */
function fallbackEditPath(tool: ChatToolCall): string | null {
  if (tool.toolKind !== "edit" || !isRecord(tool.rawInput)) return null;
  const newText = stringField(tool.rawInput, [
    "content",
    "newText",
    "new_text",
  ]);
  if (newText === null) return null;
  return (
    tool.locations.at(-1)?.path ??
    stringField(tool.rawInput, ["filePath", "file_path", "path"])
  );
}

/** Extracts candidate read/reference paths from tool inputs when ACP emitted no locations. */
function fallbackReadPath(tool: ChatToolCall): string | null {
  if (tool.toolKind === "edit" || !isRecord(tool.rawInput)) return null;
  return (
    tool.locations.at(-1)?.path ??
    stringField(tool.rawInput, [
      "filePath",
      "file_path",
      "path",
      "AbsolutePath",
      "absolute_path",
      "targetFile",
      "target_file",
      "uri",
    ])
  );
}

/** Adds a referenced file unless it is a directory, glob, or already edited. */
function addReferencedPath(
  rawPath: string | null,
  edited: Map<string, string>,
  referenced: Map<string, string>,
  matchCase: boolean,
): void {
  if (!isIndexableReferencedPath(rawPath)) return;
  const path = storedArtifactPath(rawPath);
  const key = comparablePath(path, matchCase);
  if (edited.has(key)) return;
  referenced.set(key, path);
}

/** Keeps a concrete provider path unresolved when syntax cannot prove its kind. */
function addUnknownPath(
  rawPath: string | null,
  edited: Map<string, string>,
  referenced: Map<string, string>,
  unknown: Map<string, string>,
  matchCase: boolean,
): void {
  if (
    rawPath === null ||
    rawPath.trim() === "" ||
    looksLikeGlobPattern(rawPath)
  ) {
    return;
  }
  const path = storedArtifactPath(rawPath).replace(/\/+$/, "");
  const key = comparablePath(path, matchCase);
  if (!edited.has(key) && !referenced.has(key)) unknown.set(key, path);
}

// The chat store replaces tool objects on updates. A weak key allows reopening
// the same transcript without retaining discarded sessions or sharing by id.
const outputs = cachePerPathCase<
  ChatToolCall,
  ReturnType<typeof collectToolOutputArtifacts>
>();

/** Publish only a completed parse for the immutable tool that produced it. */
export function rememberToolArtifacts(
  tool: ChatToolCall,
  result: ReturnType<typeof collectToolOutputArtifacts>,
  matchCase = false,
) {
  outputs(matchCase).set(tool, result);
}

export function toolArtifacts(tool: ChatToolCall, matchCase = false) {
  const cache = outputs(matchCase);
  let result = cache.get(tool);
  if (!result) {
    result = collectToolOutputArtifacts(tool, matchCase);
    cache.set(tool, result);
  }
  return result;
}

export function needsToolArtifacts(tool: ChatToolCall, matchCase = false) {
  return !outputs(matchCase).has(tool);
}

export function pendingToolOutputs(
  turns: ChatTurn[],
  matchCase = false,
): ChatToolCall[] {
  const pending: ChatToolCall[] = [];
  for (const turn of turns) {
    for (const item of turn.items) {
      if (
        item.kind === "toolCall" &&
        item.status !== "failed" &&
        item.status !== "cancelled" &&
        needsToolArtifacts(item, matchCase) &&
        (item.content.length > 0 || item.rawOutput !== undefined)
      )
        pending.push(item);
    }
  }
  return pending;
}

/**
 * Collects edited and referenced paths for one turn without reading diff text.
 *
 * `matchCase` keeps paths that differ in case apart. Merging them here loses one of two files for
 * good, so a project on a server needs it already while the index is built.
 */
export function collectTurnArtifactPaths(
  turn: ChatTurn,
  matchCase = false,
): {
  edited: string[];
  referenced: string[];
  directories?: string[];
  unknown?: string[];
} {
  const edited = new Map<string, string>();

  for (const item of turn.items) {
    if (
      item.kind !== "toolCall" ||
      item.status === "failed" ||
      item.status === "cancelled"
    )
      continue;
    let receivedProtocolDiff = false;
    for (const content of item.content) {
      if (content.type !== "diff") continue;
      receivedProtocolDiff = true;
      const path = storedArtifactPath(content.path);
      edited.set(comparablePath(path, matchCase), path);
    }
    if (!receivedProtocolDiff) {
      const fallback = fallbackEditPath(item);
      if (fallback !== null) {
        const path = storedArtifactPath(fallback);
        edited.set(comparablePath(path, matchCase), path);
      }
    }
  }

  const referenced = new Map<string, string>();
  const directories = new Map<string, string>();
  const unknown = new Map<string, string>();
  for (const item of turn.items) {
    if (
      item.kind !== "toolCall" ||
      item.status === "failed" ||
      item.status === "cancelled"
    )
      continue;
    for (const location of item.locations) {
      if (/[\\/]$/.test(location.path)) {
        const path = storedArtifactPath(location.path).replace(/\/+$/, "");
        directories.set(comparablePath(path, matchCase), path);
      } else {
        addReferencedPath(location.path, edited, referenced, matchCase);
        if (!isIndexableReferencedPath(location.path)) {
          addUnknownPath(location.path, edited, referenced, unknown, matchCase);
        }
      }
    }
    if (item.locations.length === 0) {
      const fallback = fallbackReadPath(item);
      addReferencedPath(fallback, edited, referenced, matchCase);
      if (!isIndexableReferencedPath(fallback)) {
        addUnknownPath(fallback, edited, referenced, unknown, matchCase);
      }
    }
    const outputArtifacts = toolArtifacts(item, matchCase);
    for (const outputPath of outputArtifacts.files) {
      const path = storedArtifactPath(outputPath);
      const key = comparablePath(path, matchCase);
      if (!edited.has(key)) referenced.set(key, path);
    }
    for (const outputDirectory of outputArtifacts.directories) {
      const path = storedArtifactPath(outputDirectory).replace(/\/+$/, "");
      directories.set(comparablePath(path, matchCase), path);
    }
    for (const outputUnknown of outputArtifacts.unknown) {
      const path = storedArtifactPath(outputUnknown).replace(/\/+$/, "");
      unknown.set(comparablePath(path, matchCase), path);
    }
  }

  return {
    edited: [...edited.values()],
    referenced: [...referenced.values()],
    ...(directories.size === 0
      ? {}
      : { directories: [...directories.values()] }),
    ...(unknown.size === 0 ? {} : { unknown: [...unknown.values()] }),
  };
}

/**
 * Builds cumulative artifact indices for each turn in order.
 * Turn i only includes files edited or referenced up to turn i, so prior turns
 * where a file was only read maintain read-only links to Files.
 *
 * A `cache` holds results of one `matchCase` only.
 */
export function collectCumulativeArtifactIndices(
  turns: ChatTurn[],
  cache?: Map<string, TurnArtifactCacheEntry>,
  matchCase = false,
): SessionArtifactIndex[] {
  if (cache !== undefined) {
    const activeTurnIds = new Set(turns.map((turn) => turn.id));
    for (const turnId of cache.keys()) {
      if (!activeTurnIds.has(turnId)) cache.delete(turnId);
    }
  }
  const edited = new Map<string, string>();
  const referenced = new Map<string, string>();
  const directories = new Map<string, string>();
  const unknown = new Map<string, string>();
  const indices: SessionArtifactIndex[] = [];
  let previousEntry: TurnArtifactCacheEntry | null = null;
  let mapsHydrated = true;

  for (const turn of turns) {
    let entry = cache?.get(turn.id);
    const toolSources = turn.items.filter(
      (item): item is ChatToolCall => item.kind === "toolCall",
    );
    const toolsUnchanged =
      entry !== undefined &&
      entry.toolSources?.length === toolSources.length &&
      entry.toolSources.every((tool, index) => tool === toolSources[index]);
    if (entry !== undefined && entry.source !== turn && toolsUnchanged) {
      entry.source = turn;
    } else if (entry === undefined || entry.source !== turn) {
      const collected = collectTurnArtifactPaths(turn, matchCase);
      entry = { source: turn, toolSources, ...collected };
      cache?.set(turn.id, entry);
    }

    if (
      entry.cumulative !== undefined &&
      entry.cumulativeParent === previousEntry
    ) {
      indices.push(entry.cumulative);
      previousEntry = entry;
      mapsHydrated = false;
      continue;
    }

    // A first turn without directory/unknown conflicts is already deduplicated.
    // Reuse its immutable arrays, hydrating maps only if a later turn needs them.
    if (!previousEntry && !entry.directories && !entry.unknown) {
      entry.cumulative = { edited: entry.edited, referenced: entry.referenced };
      entry.cumulativeParent = null;
      indices.push(entry.cumulative);
      previousEntry = entry;
      mapsHydrated = false;
      continue;
    }

    if (!mapsHydrated) {
      edited.clear();
      referenced.clear();
      directories.clear();
      unknown.clear();
      for (const path of previousEntry?.cumulative?.edited ?? []) {
        edited.set(comparablePath(path, matchCase), path);
      }
      for (const path of previousEntry?.cumulative?.referenced ?? []) {
        referenced.set(comparablePath(path, matchCase), path);
      }
      for (const path of previousEntry?.cumulative?.directories ?? []) {
        directories.set(comparablePath(path, matchCase), path);
      }
      for (const path of previousEntry?.cumulative?.unknown ?? []) {
        unknown.set(comparablePath(path, matchCase), path);
      }
      mapsHydrated = true;
    }

    for (const path of entry.edited) {
      const key = comparablePath(path, matchCase);
      edited.set(key, path);
      referenced.delete(key);
      directories.delete(key);
      unknown.delete(key);
    }
    for (const path of entry.referenced) {
      const key = comparablePath(path, matchCase);
      if (edited.has(key)) continue;
      referenced.set(key, path);
      directories.delete(key);
      unknown.delete(key);
    }
    for (const path of entry.directories ?? []) {
      const key = comparablePath(path, matchCase);
      if (edited.has(key)) continue;
      directories.set(key, path);
      referenced.delete(key);
      unknown.delete(key);
    }
    for (const path of entry.unknown ?? []) {
      const key = comparablePath(path, matchCase);
      if (!edited.has(key) && !referenced.has(key) && !directories.has(key)) {
        unknown.set(key, path);
      }
    }

    const cumulative: SessionArtifactIndex = {
      edited: [...edited.values()],
      referenced: [...referenced.values()],
      ...(directories.size === 0
        ? {}
        : { directories: [...directories.values()] }),
      ...(unknown.size === 0 ? {} : { unknown: [...unknown.values()] }),
    };
    entry.cumulative = cumulative;
    entry.cumulativeParent = previousEntry;
    indices.push(cumulative);
    previousEntry = entry;
  }

  return indices;
}

/**
 * Builds the session-wide edited/referenced sets. Pass a cache Map so only the
 * live streaming turn is recomputed while earlier turns stay memoized.
 */
export function collectSessionArtifactIndex(
  turns: ChatTurn[],
  cache?: Map<string, TurnArtifactCacheEntry>,
  matchCase = false,
): SessionArtifactIndex {
  const cumulative = collectCumulativeArtifactIndices(turns, cache, matchCase);
  return cumulative.at(-1) ?? { edited: [], referenced: [] };
}

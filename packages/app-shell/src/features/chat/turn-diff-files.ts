import { diffLines } from "diff";
import type { ChatToolCall, ChatTurn } from "@ora/chat";
import {
  isAbsoluteWorkspacePath,
  stripTaskCwdPrefix,
} from "../../lib/workspace-path";

export interface TurnDiffFile {
  path: string;
  oldText: string;
  newText: string;
  additions: number;
  deletions: number;
}

/**
 * Merges repeated edits to a path so the summary represents its complete turn-level change.
 *
 * `matchCase` is for a project on a server, where a path that differs from `cwd` only in case is
 * outside it.
 */
export function collectTurnDiffFiles(
  turn: ChatTurn,
  cwd?: string,
  matchCase = false,
): TurnDiffFile[] {
  const files = new Map<
    string,
    { path: string; oldText: string; newText: string }
  >();

  const priorCounts = new Map<string, ReturnType<typeof countTextChanges>>();
  const fragments = new Set<string>();
  function record(
    rawPath: string,
    oldText: string,
    newText: string,
    fragment = false,
  ) {
    const path = displayPath(rawPath, cwd, matchCase);
    if (!path) return;
    const previous = files.get(path);
    // Separate raw replacements can target unrelated regions. Only chain
    // snippets when the previous result is actually the next input.
    const previousFragment = fragments.has(path);
    if (fragment) fragments.add(path);
    else fragments.delete(path);
    if (
      (fragment || previousFragment) &&
      previous &&
      previous.newText !== oldText
    ) {
      const prior = priorCounts.get(path);
      const delta = countTextChanges(previous.oldText, previous.newText);
      priorCounts.set(path, {
        additions: (prior?.additions ?? 0) + delta.additions,
        deletions: (prior?.deletions ?? 0) + delta.deletions,
      });
      files.set(path, { path, oldText, newText });
      return;
    }
    files.set(path, {
      path,
      oldText: previous?.oldText ?? oldText,
      newText,
    });
  }

  for (const item of turn.items) {
    if (item.kind !== "toolCall") continue;
    // ACP status is optional. Only trust an explicit diff after a successful
    // turn in that case: raw input alone may describe an unexecuted edit.
    if (
      item.status !== "completed" &&
      !(
        item.status === undefined &&
        turn.status === "completed" &&
        turn.stopReason === "end_turn"
      )
    )
      continue;
    let receivedProtocolDiff = false;
    for (const content of item.content) {
      if (content.type !== "diff" || !content.path) continue;
      receivedProtocolDiff = true;
      record(content.path, content.oldText ?? "", content.newText);
    }
    if (!receivedProtocolDiff && item.status === "completed") {
      const fallback = rawEditDiff(item);
      if (fallback)
        record(
          fallback.path,
          fallback.oldText,
          fallback.newText,
          fallback.fragment,
        );
    }
  }

  return [...files.values()].map((file) => {
    const prior = priorCounts.get(file.path);
    const delta = countTextChanges(file.oldText, file.newText);
    return {
      ...file,
      additions: delta.additions + (prior?.additions ?? 0),
      deletions: delta.deletions + (prior?.deletions ?? 0),
    };
  });
}

/** Counts changed lines using the same line-diff semantics as the rendered viewer. */
function countTextChanges(
  oldText: string,
  newText: string,
): {
  additions: number;
  deletions: number;
} {
  let additions = 0;
  let deletions = 0;
  for (const part of diffLines(oldText, newText)) {
    const lineCount = part.value.endsWith("\n")
      ? (part.count ?? 0)
      : (part.count ?? 1);
    if (part.added) additions += lineCount;
    if (part.removed) deletions += lineCount;
  }
  return { additions, deletions };
}

/** Recognizes full writes and paired string replacements when ACP omitted the diff. */
export function rawEditDiff(tool: ChatToolCall) {
  if (tool.toolKind !== "edit" || !isRecord(tool.rawInput)) return null;
  const path =
    tool.locations.at(-1)?.path ||
    stringField(tool.rawInput, ["filePath", "file_path", "path"]);
  if (!path) return null;
  const newText = stringField(tool.rawInput, [
    "content",
    "newText",
    "new_text",
  ]);
  if (newText !== null) {
    return {
      path,
      fragment: false,
      oldText: stringField(tool.rawInput, ["oldText", "old_text"]) ?? "",
      newText,
    };
  }
  for (const [before, after] of [
    ["old_string", "new_string"],
    ["oldString", "newString"],
    ["old_str", "new_str"],
  ] as const) {
    const oldText = tool.rawInput[before];
    const replacement = tool.rawInput[after];
    if (
      tool.status === "completed" &&
      !tool.settledByTurnEnd &&
      typeof oldText === "string" &&
      typeof replacement === "string" &&
      tool.rawInput.replace_all !== true &&
      tool.rawInput.replaceAll !== true
    ) {
      return { path, oldText, newText: replacement, fragment: true };
    }
  }
  return null;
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

/** Removes the private managed-worktree prefix from absolute provider paths. */
export function displayPath(
  path: string,
  cwd?: string,
  matchCase = false,
): string {
  if (!isAbsoluteWorkspacePath(path)) {
    return path.replaceAll("\\", "/").replace(/^\.\//, "");
  }
  if (cwd) return stripTaskCwdPrefix(path, cwd, matchCase) ?? path;
  const managedWorktreePath = path.match(
    /[\\/]worktrees[\\/][^\\/]+[\\/](.+)$/,
  )?.[1];
  return managedWorktreePath?.replaceAll("\\", "/") ?? path;
}

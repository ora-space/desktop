import type { UrlTransform } from "react-markdown";
import type {
  NativeSessionSummary,
  NativeTranscriptEntry,
  NativeUsage,
} from "@ora/contracts";

/** Time buckets for grouping sidebar sessions without deep folder nesting. */
export type TimeBucket = "today" | "yesterday" | "week" | "older";

/** Unique selection key for a native session across harnesses. */
export function nativeSessionKey(
  session: Pick<NativeSessionSummary, "harness" | "nativeSessionId">,
): string {
  return `${session.harness}:${session.nativeSessionId}`;
}

/** Sums every token counter an agent reported for one session. */
export function totalTokens(usage: NativeUsage): number {
  return (
    usage.inputTokens +
    usage.outputTokens +
    usage.reasoningTokens +
    usage.cacheReadTokens +
    usage.cacheWriteTokens
  );
}

/** Compact token display (e.g. `14.2k`, `1.1M`) so counts fit cleanly inside narrow rows. */
export function compactTokens(count: number): string {
  if (count >= 1_000_000) return `${(count / 1_000_000).toFixed(1)}M`;
  if (count >= 1_000) return `${(count / 1_000).toFixed(1)}k`;
  return String(count);
}

/** Formats a USD cost, omitting sub-cent noise unless positive. */
export function prettyCost(costUsd: number | null): string | null {
  if (costUsd === null || !Number.isFinite(costUsd) || costUsd <= 0) {
    return null;
  }
  return costUsd < 0.01 ? costUsd.toFixed(4) : costUsd.toFixed(2);
}

/** Normalizes Windows and POSIX separators for consistent project grouping and matching. */
export function normalizePath(path: string): string {
  return path.replace(/\\/g, "/").replace(/\/+$/, "");
}

/**
 * Produces a concise human-readable label for a session's working directory.
 * Ora worktree directories (`.../.ora/worktrees/<hash>`) collapse to a short label so rows stay legible.
 */
export function projectLabel(cwd: string): string {
  const normalized = normalizePath(cwd);
  if (!normalized) return "—";
  const worktreeMarker = "/.ora/worktrees/";
  const worktreeIndex = normalized.indexOf(worktreeMarker);
  if (worktreeIndex !== -1) {
    const tail = normalized.slice(worktreeIndex + worktreeMarker.length);
    const shortId = tail.split("/")[0]?.slice(0, 8) ?? tail;
    return `worktree/${shortId}`;
  }
  const parts = normalized.split("/").filter(Boolean);
  return parts.at(-1) ?? normalized;
}

/** Classifies an RFC 3339 timestamp into a sidebar time bucket relative to `now`. */
export function timeBucket(iso: string | null, now = new Date()): TimeBucket {
  if (!iso) return "older";
  const parsed = new Date(iso);
  if (Number.isNaN(parsed.getTime())) return "older";
  const startOfToday = new Date(
    now.getFullYear(),
    now.getMonth(),
    now.getDate(),
  ).getTime();
  const ts = parsed.getTime();
  const dayMs = 86_400_000;
  if (ts >= startOfToday) return "today";
  if (ts >= startOfToday - dayMs) return "yesterday";
  if (ts >= startOfToday - 7 * dayMs) return "week";
  return "older";
}

/** Compact timestamp for sidebar rows: clock time for today, month/day for older entries. */
export function prettyTimestamp(iso: string | null, locale: string): string {
  if (!iso) return "";
  const parsed = new Date(iso);
  if (Number.isNaN(parsed.getTime())) return "";
  const now = new Date();
  const sameDay =
    parsed.getFullYear() === now.getFullYear() &&
    parsed.getMonth() === now.getMonth() &&
    parsed.getDate() === now.getDate();
  return sameDay
    ? parsed.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" })
    : parsed.toLocaleDateString(locale, { month: "short", day: "numeric" });
}

/** Full readable date-time for the detail header metadata bar. */
export function prettyDateTime(iso: string | null, locale: string): string {
  if (!iso) return "";
  const parsed = new Date(iso);
  if (Number.isNaN(parsed.getTime())) return "";
  return parsed.toLocaleString(locale, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

/** An agent-injected XML context block separated from the user's actual message. */
export interface InjectedContextBlock {
  tag: string;
  content: string;
}

/** Known top-level XML tag names agents inject into user prompts. */
const INJECTED_TAG_RE =
  /^<([a-zA-Z][a-zA-Z0-9_-]*(?:_skills|_root|_context|-reminder|-caveat|-message|-name|-args|instructions|environment_details|context))(?:\s[^>]*)?>$/;

/**
 * Separates agent-injected XML blocks (such as `<available_skills>…</available_skills>` or
 * `<system-reminder>…</system-reminder>`) from the human-authored body so the UI can collapse
 * machine boilerplate without discarding it.
 */
export function splitInjectedContext(text: string): {
  injected: InjectedContextBlock[];
  body: string;
} {
  const lines = text.split(/\r?\n/);
  const injected: InjectedContextBlock[] = [];
  const bodyLines: string[] = [];
  let activeTag: string | null = null;
  let buffer: string[] = [];

  for (const line of lines) {
    const trimmed = line.trim();
    if (activeTag === null) {
      const openMatch = INJECTED_TAG_RE.exec(trimmed);
      if (openMatch && !trimmed.includes(`</${openMatch[1]}>`)) {
        activeTag = openMatch[1]!;
        buffer = [line];
        continue;
      }
      // Single-line self-contained injected tag such as `<command-name>/plan</command-name>`.
      const inlineMatch = /^<([a-zA-Z][a-zA-Z0-9_-]*)>([\s\S]*)<\/\1>$/.exec(
        trimmed,
      );
      if (
        inlineMatch &&
        /(?:available_skills|system-reminder|local-command|command-message|command-name|command-args|workspace_root)/.test(
          inlineMatch[1]!,
        )
      ) {
        injected.push({ tag: inlineMatch[1]!, content: trimmed });
        continue;
      }
      bodyLines.push(line);
    } else {
      buffer.push(line);
      if (trimmed === `</${activeTag}>`) {
        injected.push({ tag: activeTag, content: buffer.join("\n") });
        activeTag = null;
        buffer = [];
      }
    }
  }
  // Unclosed tag falls back to body so we never accidentally swallow a user message.
  if (activeTag !== null) {
    bodyLines.push(...buffer);
  }
  return {
    injected,
    body: bodyLines.join("\n").trim(),
  };
}

/** Semantic category for a tool invocation, driving icons, summaries, and specialized renderers. */
export type NativeToolKind =
  "edit" | "shell" | "read" | "search" | "web" | "other";

/** Extracted diff payload for file edit/write tool calls. */
export interface NativeToolDiff {
  path: string;
  oldText: string;
  newText: string;
}

/** Paired tool invocation + optional result for rendering inside an activity timeline. */
export interface PairedToolCall {
  id: string;
  name: string;
  kind: NativeToolKind;
  summary: string | null;
  input: unknown;
  resultText: string | null;
  isError: boolean;
  diff: NativeToolDiff | null;
  shellCommand: string | null;
}

/** Reads the first string property matching any candidate key from an unknown tool input object. */
function pickString(input: unknown, keys: readonly string[]): string | null {
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    return null;
  }
  const record = input as Record<string, unknown>;
  for (const key of keys) {
    const value = record[key];
    if (typeof value === "string" && value.length > 0) return value;
  }
  return null;
}

/** Classifies a tool invocation and extracts specialized diff / shell / path metadata. */
export function describeToolCall(
  id: string,
  name: string,
  input: unknown,
  result: { text: string; isError: boolean } | null,
): PairedToolCall {
  const lower = name.toLowerCase();
  const path = pickString(input, [
    "file_path",
    "filePath",
    "path",
    "target_file",
    "filename",
  ]);
  const command = pickString(input, ["command", "cmd", "commandLine"]);

  let kind: NativeToolKind = "other";
  let diff: NativeToolDiff | null = null;
  let shellCommand: string | null = null;
  let summary: string | null = path ?? null;

  if (
    lower.includes("edit") ||
    lower === "write" ||
    lower === "write_file" ||
    lower === "str_replace" ||
    lower.includes("patch")
  ) {
    kind = "edit";
    const oldText = pickString(input, [
      "old_string",
      "oldText",
      "old_str",
      "target",
    ]);
    const newText = pickString(input, [
      "new_string",
      "newText",
      "new_str",
      "replacement",
      "content",
    ]);
    if (newText !== null && (oldText !== null || lower.includes("write"))) {
      diff = {
        path: path ?? name,
        oldText: oldText ?? "",
        newText,
      };
    }
  } else if (
    lower === "bash" ||
    lower.includes("shell") ||
    lower.includes("exec") ||
    lower === "run_command"
  ) {
    kind = "shell";
    shellCommand = command;
    summary = command
      ? (command.split(/\r?\n/)[0]?.slice(0, 120) ?? null)
      : null;
  } else if (
    lower === "read" ||
    lower === "read_file" ||
    lower === "view" ||
    lower === "ls" ||
    lower === "list_dir"
  ) {
    kind = "read";
  } else if (
    lower.includes("grep") ||
    lower.includes("glob") ||
    lower.includes("search") ||
    lower.includes("find")
  ) {
    kind = "search";
    summary =
      pickString(input, ["pattern", "query", "glob", "path"]) ?? summary;
  } else if (
    lower.includes("web") ||
    lower.includes("fetch") ||
    lower.includes("http")
  ) {
    kind = "web";
    summary = pickString(input, ["url", "query"]) ?? summary;
  }

  return {
    id,
    name,
    kind,
    summary,
    input,
    resultText: result?.text ?? null,
    isError: result?.isError ?? false,
    diff,
    shellCommand,
  };
}

/** One item inside a collapsed assistant activity timeline. */
export type ActivityStep =
  { kind: "thinking"; text: string } | { kind: "tool"; tool: PairedToolCall };

/** Normalized display block derived from raw transcript entries across all agents. */
export type NormalizedBlock =
  | {
      kind: "user";
      timestamp: string | null;
      subagentOf: string | null;
      subagentLabel: string | null;
      text: string;
      images: Array<{ mimeType: string; data: string }>;
    }
  | {
      kind: "assistant";
      timestamp: string | null;
      model: string | null;
      subagentOf: string | null;
      subagentLabel: string | null;
      segments: Array<
        | { kind: "activity"; steps: ActivityStep[] }
        | { kind: "text"; text: string }
        | { kind: "image"; mimeType: string; data: string }
      >;
    };

/**
 * Normalizes agent-specific transcript layouts into one clean conversational model:
 * - pairs every `tool_result` (whether inside Claude's `user` rows or Pi's `tool` rows) with its `tool_use`
 * - drops pure tool-result wrapper entries so they never appear as spurious user bubbles
 * - merges consecutive assistant thinking & tool steps into collapsible activity groups.
 */
export function normalizeTranscript(
  entries: readonly NativeTranscriptEntry[],
): NormalizedBlock[] {
  const resultsById = new Map<string, { text: string; isError: boolean }>();
  const toolImagesById = new Map<
    string,
    Array<{ mimeType: string; data: string }>
  >();

  for (const entry of entries) {
    let lastToolId: string | null = null;
    for (const part of entry.parts) {
      if (part.kind === "tool_result") {
        resultsById.set(part.toolUseId, {
          text: part.text,
          isError: part.isError,
        });
        lastToolId = part.toolUseId;
      } else if (part.kind === "image" && entry.role === "tool" && lastToolId) {
        const list = toolImagesById.get(lastToolId) ?? [];
        list.push({ mimeType: part.mimeType, data: part.data });
        toolImagesById.set(lastToolId, list);
      }
    }
  }

  const blocks: NormalizedBlock[] = [];

  for (const entry of entries) {
    if (entry.role === "tool") {
      continue;
    }

    if (entry.role === "user") {
      const texts: string[] = [];
      const images: Array<{ mimeType: string; data: string }> = [];
      for (const part of entry.parts) {
        if (part.kind === "text") texts.push(part.text);
        else if (part.kind === "image") {
          images.push({ mimeType: part.mimeType, data: part.data });
        }
      }
      const joined = texts.join("\n\n").trim();
      // Skip Claude Code synthetic `user` rows that only wrapped `tool_result` blocks.
      if (!joined && images.length === 0) continue;
      blocks.push({
        kind: "user",
        timestamp: entry.timestamp,
        subagentOf: entry.subagentOf,
        subagentLabel: entry.subagentLabel ?? entry.subagentOf,
        text: joined,
        images,
      });
      continue;
    }

    // Assistant entry: merge into previous assistant block of the same subagent scope so
    // multi-row streamed turns (Claude Code splits thinking/tool_use/text across rows) stay unified.
    const previous = blocks.at(-1);
    const target: Extract<NormalizedBlock, { kind: "assistant" }> =
      previous &&
      previous.kind === "assistant" &&
      previous.subagentOf === entry.subagentOf
        ? previous
        : (() => {
            const created: Extract<NormalizedBlock, { kind: "assistant" }> = {
              kind: "assistant",
              timestamp: entry.timestamp,
              model: entry.model,
              subagentOf: entry.subagentOf,
              subagentLabel: entry.subagentLabel ?? entry.subagentOf,
              segments: [],
            };
            blocks.push(created);
            return created;
          })();

    if (!target.model && entry.model) target.model = entry.model;

    const pushActivity = (step: ActivityStep) => {
      const lastSeg = target.segments.at(-1);
      if (lastSeg && lastSeg.kind === "activity") {
        lastSeg.steps.push(step);
      } else {
        target.segments.push({ kind: "activity", steps: [step] });
      }
    };

    for (const part of entry.parts) {
      if (part.kind === "thinking") {
        if (part.text.trim())
          pushActivity({ kind: "thinking", text: part.text });
      } else if (part.kind === "tool_use") {
        const paired = describeToolCall(
          part.id,
          part.name,
          part.input,
          resultsById.get(part.id) ?? null,
        );
        pushActivity({ kind: "tool", tool: paired });
        const attached = toolImagesById.get(part.id);
        if (attached) {
          for (const img of attached) {
            target.segments.push({ kind: "image", ...img });
          }
        }
      } else if (part.kind === "text") {
        if (!part.text.trim()) continue;
        const lastSeg = target.segments.at(-1);
        if (lastSeg && lastSeg.kind === "text") {
          lastSeg.text = `${lastSeg.text}\n\n${part.text}`;
        } else {
          target.segments.push({ kind: "text", text: part.text });
        }
      } else if (part.kind === "image") {
        target.segments.push({
          kind: "image",
          mimeType: part.mimeType,
          data: part.data,
        });
      }
    }
  }

  return blocks.filter(
    (block) => block.kind !== "assistant" || block.segments.length > 0,
  );
}

/**
 * Hast property that carries a blocked image's original URL from the URL transform to the
 * placeholder renderer. It is only ever shown as the placeholder's `title` text.
 */
const BLOCKED_IMAGE_URL_PROPERTY = "dataNativeBlockedSrc";

/** Reads the original URL of an image whose `src` the transcript URL transform blocked. */
export function blockedTranscriptImageUrl(
  node:
    | {
        properties?: object;
      }
    | undefined,
): string | undefined {
  const value = (node?.properties as Record<string, unknown> | undefined)?.[
    BLOCKED_IMAGE_URL_PROPERTY
  ];
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

/**
 * Restricts `data:image/*` strictly to `<img src>` and permits only `http:`, `https:`, and
 * `mailto:` on `<a href>`. Every other scheme (`data:` links, `javascript:`, `file:`, etc.)
 * is dropped by returning `undefined` so no empty `href=""`/`src=""` attribute renders
 * (root ADR D4). A blocked image keeps its original URL on the node for the placeholder title.
 */
export const nativeTranscriptUrlTransform: UrlTransform = (url, key, node) => {
  const trimmed = url.trim();
  if (key === "src" && (!node || node.tagName === "img")) {
    if (/^data:image\//i.test(trimmed)) return trimmed;
    if (node) {
      (node.properties as Record<string, unknown>)[BLOCKED_IMAGE_URL_PROPERTY] =
        trimmed;
    }
    return undefined;
  }
  if (key === "href") {
    return /^(https?:|mailto:)/i.test(trimmed) ? trimmed : undefined;
  }
  return undefined;
};

/** Structural equality for normalized blocks so memoized turns skip re-rendering across page loads. */
export function areNormalizedBlocksEqual(
  left: NormalizedBlock,
  right: NormalizedBlock,
): boolean {
  if (left === right) return true;
  if (
    left.kind !== right.kind ||
    left.timestamp !== right.timestamp ||
    left.subagentOf !== right.subagentOf ||
    left.subagentLabel !== right.subagentLabel
  ) {
    return false;
  }
  if (left.kind === "user" && right.kind === "user") {
    if (
      left.text !== right.text ||
      left.images.length !== right.images.length
    ) {
      return false;
    }
    return left.images.every(
      (img, index) =>
        img.mimeType === right.images[index]?.mimeType &&
        img.data === right.images[index]?.data,
    );
  }
  if (left.kind === "assistant" && right.kind === "assistant") {
    if (
      left.model !== right.model ||
      left.segments.length !== right.segments.length
    ) {
      return false;
    }
    return left.segments.every((seg, index) => {
      const other = right.segments[index];
      if (!other || seg.kind !== other.kind) return false;
      if (seg.kind === "text" && other.kind === "text") {
        return seg.text === other.text;
      }
      if (seg.kind === "image" && other.kind === "image") {
        return seg.mimeType === other.mimeType && seg.data === other.data;
      }
      if (seg.kind === "activity" && other.kind === "activity") {
        if (seg.steps.length !== other.steps.length) return false;
        return seg.steps.every((step, stepIndex) => {
          const otherStep = other.steps[stepIndex];
          if (!otherStep || step.kind !== otherStep.kind) return false;
          if (step.kind === "thinking" && otherStep.kind === "thinking") {
            return step.text === otherStep.text;
          }
          if (step.kind === "tool" && otherStep.kind === "tool") {
            const a = step.tool;
            const b = otherStep.tool;
            return (
              a.id === b.id &&
              a.name === b.name &&
              a.kind === b.kind &&
              a.summary === b.summary &&
              a.input === b.input &&
              a.resultText === b.resultText &&
              a.isError === b.isError &&
              a.shellCommand === b.shellCommand &&
              a.diff?.path === b.diff?.path &&
              a.diff?.oldText === b.diff?.oldText &&
              a.diff?.newText === b.diff?.newText
            );
          }
          return false;
        });
      }
      return false;
    });
  }
  return false;
}

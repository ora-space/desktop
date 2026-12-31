import type {
  WorkflowAgentCompletion,
  WorkflowAgentCompletionFile,
} from "@ora/workflow-mock";

/** Narrows one stored completion value without trusting malformed imported data. */
function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Drops the runtime checklist opt-in while preserving every other completion field.
 *
 * A completion that only carried `checklist` disappears entirely; files and malformed values the
 * validator should keep rejecting ride through unchanged. Non-record declarations are returned
 * as-is so normalization never hides an invalid imported value.
 */
export function withoutAgentChecklist(
  completion: unknown,
): WorkflowAgentCompletion | undefined {
  if (completion === undefined || completion === null) {
    return undefined;
  }
  if (!isRecord(completion)) {
    return completion as WorkflowAgentCompletion;
  }
  const rest = Object.fromEntries(
    Object.entries(completion).filter(([key]) => key !== "checklist"),
  );
  return Object.keys(rest).length > 0
    ? (rest as unknown as WorkflowAgentCompletion)
    : undefined;
}

/**
 * Builds the completion declaration after the file rows change.
 *
 * The runtime checklist opt-in and any imported unknown keys stay in place so the validator
 * still sees them; only `files` follows the edited rows, and it is omitted when the last row is
 * removed while the checklist remains enabled.
 */
export function mergeAgentCompletionFiles(
  current: unknown,
  files: unknown[],
): WorkflowAgentCompletion | undefined {
  if (!isRecord(current)) {
    return files.length > 0
      ? { files: files as WorkflowAgentCompletionFile[] }
      : undefined;
  }
  const rest = Object.fromEntries(
    Object.entries(current).filter(([key]) => key !== "files"),
  );
  if (files.length === 0 && Object.keys(rest).length === 0) {
    return undefined;
  }
  return {
    ...rest,
    ...(files.length > 0
      ? { files: files as WorkflowAgentCompletionFile[] }
      : {}),
  } as unknown as WorkflowAgentCompletion;
}

/** Pretty-prints structured control-node output while preserving ordinary text verbatim. */
export function formatWorkflowNodeOutput(output: string): string {
  try {
    const value: unknown = JSON.parse(output);
    return typeof value === "string" ? value : JSON.stringify(value, null, 2);
  } catch {
    return output;
  }
}

/**
 * True when the output is JSON the reader scans as data. The stage keeps such output verbatim
 * in a monospace block and renders everything else as Markdown prose.
 */
export function isStructuredWorkflowNodeOutput(output: string): boolean {
  try {
    JSON.parse(output);
    return true;
  } catch {
    return false;
  }
}

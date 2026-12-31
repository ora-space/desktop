/**
 * Re-indents structured JSON from its own tokens. Values are never round-tripped through
 * JavaScript numbers, so integers beyond the safe range keep every digit the node produced.
 */
function indentJsonTokens(output: string): string | null {
  const tokens: string[] = [];
  let index = 0;
  while (index < output.length) {
    const char = output[index]!;
    if (char === '"') {
      let end = index + 1;
      let closed = false;
      while (end < output.length) {
        const current = output[end]!;
        if (current === "\\") {
          end += 2;
          continue;
        }
        end += 1;
        if (current === '"') {
          closed = true;
          break;
        }
      }
      if (!closed) {
        return null;
      }
      tokens.push(output.slice(index, end));
      index = end;
      continue;
    }
    if ("{}[]:,".includes(char)) {
      tokens.push(char);
      index += 1;
      continue;
    }
    if (/\s/.test(char)) {
      index += 1;
      continue;
    }
    let end = index;
    while (end < output.length) {
      const current = output[end]!;
      if (/\s/.test(current) || '{}[]:,"'.includes(current)) {
        break;
      }
      end += 1;
    }
    tokens.push(output.slice(index, end));
    index = end;
  }

  let formatted = "";
  let depth = 0;
  for (let position = 0; position < tokens.length; position += 1) {
    const token = tokens[position]!;
    const previous = tokens[position - 1];
    const next = tokens[position + 1];
    switch (token) {
      case "{":
      case "[":
        formatted += token;
        if (next !== "}" && next !== "]") {
          depth += 1;
          formatted += `\n${"  ".repeat(depth)}`;
        }
        break;
      case "}":
      case "]":
        if (previous !== "{" && previous !== "[") {
          depth -= 1;
          formatted += `\n${"  ".repeat(depth)}`;
        }
        formatted += token;
        break;
      case ",":
        formatted += `,\n${"  ".repeat(depth)}`;
        break;
      case ":":
        formatted += ": ";
        break;
      default:
        formatted += token;
    }
  }
  return formatted;
}

/**
 * Pretty-prints structured control-node output without losing digits, while preserving
 * ordinary text verbatim. JSON string values render as their text, matching the prose block.
 */
export function formatWorkflowNodeOutput(output: string): string {
  try {
    const value: unknown = JSON.parse(output);
    if (typeof value === "string") {
      return value;
    }
  } catch {
    return output;
  }
  return indentJsonTokens(output) ?? output;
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

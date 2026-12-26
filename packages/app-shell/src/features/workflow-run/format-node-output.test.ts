import { describe, expect, it } from "vitest";
import {
  formatWorkflowNodeOutput,
  isStructuredWorkflowNodeOutput,
} from "./format-node-output";

describe("formatWorkflowNodeOutput", () => {
  it("keeps ordinary text verbatim", () => {
    const text = "  ## 标题\n\n结论写进产物包。";
    expect(formatWorkflowNodeOutput(text)).toBe(text);
  });

  it("pretty-prints structured output the way JSON.stringify does", () => {
    const output =
      '{"files":[{"path":"a.ts","lines":[1,2]}],"ok":true,"note":null}';
    expect(formatWorkflowNodeOutput(output)).toBe(
      JSON.stringify(JSON.parse(output), null, 2),
    );
  });

  it("keeps empty containers inline", () => {
    expect(formatWorkflowNodeOutput('{"a":{},"b":[]}')).toBe(
      '{\n  "a": {},\n  "b": []\n}',
    );
  });

  it("preserves integers beyond the safe range exactly as written", () => {
    const output = '{"id":9223372036854775807,"files":2}';
    const formatted = formatWorkflowNodeOutput(output);
    expect(formatted).toBe('{\n  "id": 9223372036854775807,\n  "files": 2\n}');
    expect(formatted).toContain("9223372036854775807");
    expect(formatted).not.toContain("9223372036854776000");
  });

  it("keeps number literals that JSON.parse would rewrite", () => {
    expect(formatWorkflowNodeOutput('{"ratio":1.0,"exp":1e3}')).toBe(
      '{\n  "ratio": 1.0,\n  "exp": 1e3\n}',
    );
  });

  it("preserves escaping inside strings instead of decoding it", () => {
    const output = '{"path":"a\\\\b\\"c\\u4e2d"}';
    expect(formatWorkflowNodeOutput(output)).toBe(
      '{\n  "path": "a\\\\b\\"c\\u4e2d"\n}',
    );
  });

  it("renders a JSON string value as its text", () => {
    expect(formatWorkflowNodeOutput('"已经完成的文本"')).toBe("已经完成的文本");
  });

  it("returns malformed JSON verbatim", () => {
    expect(formatWorkflowNodeOutput('{"id":9223372036854775807')).toBe(
      '{"id":9223372036854775807',
    );
  });
});

describe("isStructuredWorkflowNodeOutput", () => {
  it("recognises JSON data and rejects prose", () => {
    expect(isStructuredWorkflowNodeOutput('{"id":9223372036854775807}')).toBe(
      true,
    );
    expect(isStructuredWorkflowNodeOutput("## 结论\n\n正常文本")).toBe(false);
  });
});

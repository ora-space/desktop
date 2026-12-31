import { describe, expect, it } from "vitest";
import { markdownPreviewLimit } from "./workspace-file-viewer-utils";

describe("Markdown preview limits", () => {
  it.each([
    ["99 nested quotes", "> ".repeat(99) + "text", null],
    ["100 nested quotes", "> ".repeat(100) + "text", "complexity"],
    ["mixed list and quote", "- " + "> ".repeat(5000) + "text", "complexity"],
    ["ordered lists", "13) ".repeat(5000) + "text", "complexity"],
    ["dense inline markup", "*x **y ".repeat(3000), "complexity"],
    ["long line limit", "x".repeat(16384), null],
    ["long line", "x".repeat(16385), "complexity"],
    ["many tags", "<b>x</b>".repeat(1000), "complexity"],
    ["1500 CRLF rows", "x\r\n".repeat(1499) + "x", null],
    ["1501 CR rows", "x\r".repeat(1500), "size"],
    ["100k chars", ("x".repeat(999) + "\n").repeat(100), null],
    ["over 100k", ("x".repeat(999) + "\n").repeat(100) + "x", "size"],
    [
      "nested-looking fenced code",
      "````md\n```\n" + "> ".repeat(120) + "\n````",
      null,
    ],
    [
      "after a closed fence",
      "~~~ts\nlet x\n~~~~\n" + "> ".repeat(100),
      "complexity",
    ],
    [
      "ordinary Markdown",
      "# Title\n\n- **important**\n  - _nested_\n\n> quote",
      null,
    ],
  ])("%s", (_, content, expected) => {
    expect(markdownPreviewLimit(content!)).toBe(expected);
  });
});

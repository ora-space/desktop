import assert from "node:assert/strict";
import {
  escapeForGitHub,
  MAX_RELEASE_BODY_LENGTH,
  releaseBody,
  releaseBodyOf,
} from "./release-body.ts";
import type { ReleaseNote } from "./release-notes.ts";

Deno.test("the Release text lists every entry by language and category", () => {
  const entry = (category: string, name: string) => ({
    category,
    "zh-CN": `${name} 中文`,
    "en-US": `${name} English`,
  });
  const note = {
    schema: 1,
    version: "0.10.0",
    date: "2026-12-24",
    entries: [
      entry("fix", "one"),
      entry("important", "two"),
      entry("fix", "three"),
      entry("feature", "four"),
    ],
  } as ReleaseNote;
  assert.equal(
    releaseBody(note),
    `## 中文

### 重要

- two 中文

### 新功能

- four 中文

### 修复

- one 中文
- three 中文

## English

### Important

- two English

### New

- four English

### Fixes

- one English
- three English
`,
  );
});

Deno.test("a text that GitHub cannot show completely is refused", () => {
  const noteWith = (text: string) =>
    ({
      schema: 1,
      version: "0.10.0",
      date: "2026-12-24",
      entries: Array.from({ length: 50 }, () => ({
        category: "fix",
        "zh-CN": text,
        "en-US": text,
      })),
    }) as ReleaseNote;
  // The largest valid notes fit as ordinary text, and exceed the limit when every character is escaped.
  const body = releaseBodyOf([noteWith("字".repeat(500))], "0.10.0");
  assert.ok(body.length <= MAX_RELEASE_BODY_LENGTH);
  assert.throws(
    () => releaseBodyOf([noteWith("@".repeat(500))], "0.10.0"),
    /shorten its notes/,
  );
});

// The expected forms were rendered by GitHub's Markdown API: each shows the note as written, without a
// link, mention, emoji or formula.
const escaped: [string, string][] = [
  ["Ask @octocat", "Ask @<span></span>octocat"],
  ["See #1132", "See #<span></span>1132"],
  ["See GH-1132", "See GH<span></span>-1132"],
  ["https://a.b", "https:<span></span>//a.b"],
  ["www.a.b", "www<span></span>.a.b"],
  ["at 38a24de2837c0", "at 38a24d<span></span>e2837c<span></span>0"],
  [":smile: and $x$", ":<span></span>smile: and $<span></span>x$<span></span>"],
  ["Time: 10", "Time: 10"],
  ["![a](b) <b>c</b>", "\\!\\[<span></span>a\\](b) \\<b\\>c\\</b\\>"],
  ["`a` *b* _c_ ~d~ | \\", "\\`a\\` \\*b\\* \\_c\\_ \\~d\\~ \\| \\\\"],
  ["&lt; & co", "&amp;lt; &amp; co"],
  ["# a", "#<span></span> a"],
  ["- a", "\\- a"],
  ["[x] a", "\\[<span></span>x\\] a"],
  ["+ a", "\\+ a"],
  ["1. a", "1<span></span>. a"],
  ["> a", "\\> a"],
];
for (const [text, expected] of escaped) {
  Deno.test(`GitHub shows ${JSON.stringify(text)} as written`, () => {
    assert.equal(escapeForGitHub(text), expected);
  });
}

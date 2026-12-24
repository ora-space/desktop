// Writes the text of a GitHub Release from the notes, so that no second version is maintained by hand.
import { RELEASE_NOTE_CATEGORIES, type ReleaseNote } from "./release-notes.ts";

const sections = [
  {
    locale: "zh-CN",
    title: "中文",
    categories: {
      important: "重要",
      feature: "新功能",
      improvement: "改进",
      fix: "修复",
    },
  },
  {
    locale: "en-US",
    title: "English",
    categories: {
      important: "Important",
      feature: "New",
      improvement: "Improvements",
      fix: "Fixes",
    },
  },
] as const;

// GitHub links mentions, references, addresses, checkboxes and commits after it has rendered Markdown, so escapes and
// comments do not stop it. An empty element splits the text it looks at and displays as nothing.
const split = "<span></span>";

/** Makes GitHub display a plain-text note exactly as written, without markup, links or notifications. */
export function escapeForGitHub(text: string): string {
  return text
    .trim()
    .replace(/[\\`*_[\]<>~|!]/g, "\\$&")
    .replace(/&/g, "&amp;")
    .replace(/^(?:[-+]|\d+(?=[.)]))/, (start) =>
      /\d/.test(start) ? `${start}${split}` : `\\${start}`,
    )
    .replace(/\b[0-9a-f]{7,}\b/gi, (hex) =>
      hex.replace(/.{6}(?=.)/g, `$&${split}`),
    )
    .replace(/\b(?:www(?=\.)|GH(?=-))/gi, `$&${split}`)
    .replace(/[@#$[]|:(?=\S)/g, `$&${split}`);
}

/** Lists every entry by language and category; categories without entries are left out. */
export function releaseBody(note: ReleaseNote): string {
  return sections
    .flatMap(({ locale, title, categories }) => [
      `## ${title}`,
      ...RELEASE_NOTE_CATEGORIES.flatMap((category) => {
        const entries = note.entries.filter(
          (entry) => entry.category === category,
        );
        return entries.length === 0
          ? []
          : [
              `### ${categories[category]}`,
              entries
                .map((entry) => `- ${escapeForGitHub(entry[locale])}`)
                .join("\n"),
            ];
      }),
    ])
    .join("\n\n")
    .concat("\n");
}

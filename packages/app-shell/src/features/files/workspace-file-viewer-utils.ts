export const MAX_HIGHLIGHT_BYTES = 512 * 1024;

// Unlike the source viewer, GFM mounts the entire document, including every
// table row and code block. Bound both long paragraphs and dense line lists.
export function markdownPreviewLimit(
  content: string,
): "size" | "complexity" | null {
  if (content.length > 100_000) return "size";
  const lines = content.split(/\r\n|\r|\n/, 1501);
  if (lines.length > 1500) return "size";

  // Literal fenced code does not create Markdown containers or emphasis nodes.
  let fence = "";
  for (const line of lines) {
    const marker = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line);
    if (fence) {
      if (marker && marker[1].startsWith(fence) && !marker[2].trim())
        fence = "";
      continue;
    }
    if (marker && (marker[1][0] === "~" || !marker[2].includes("`"))) {
      fence = marker[1];
      continue;
    }
    // Reject expensive single lines before either Markdown or Shiki parses them.
    if (
      line.length > 16_384 ||
      /^(?:[ \t]*(?:>|(?:[-+*]|\d{1,9}[.)])[ \t])){100}/.test(line) ||
      (line.match(/[*_~<>]/g)?.length ?? 0) > 1024
    )
      return "complexity";
  }
  return null;
}

// This is a display heuristic, not YAML deserialization. Require a block of
// fields, not a single key-like line somewhere between horizontal rules.
export function markdownMetadata(content: string): string {
  const header =
    /^\uFEFF?---[ \t]*\r?\n([\s\S]*?)\r?\n---[ \t]*(?:\r?\n|$)/.exec(content);
  if (!header) return "";
  let fields = 0;
  let firstKey = "";
  for (const line of header[1].split(/\r?\n/)) {
    if (!line.trim() || line.startsWith("#")) continue;
    if (fields && /^(?:[ \t]|-\s)/.test(line)) continue;
    const field = /^([\w.-]+)[ \t]*:(?:[ \t]|$)/.exec(line);
    if (!field) return "";
    if (fields === 0) firstKey = field[1];
    fields++;
  }
  // A lone "Note: ..." is indistinguishable from prose. Prefer Markdown
  // unless it uses a conventional document or skill metadata key.
  return fields > 1 ||
    // Specs decisions use lowercase status alone. "Status: **ready**" is prose.
    firstKey === "status" ||
    /^(?:name|description|title|date|author|authors|tags|layout|draft|slug|summary|categories|version|metadata|license)$/i.test(
      firstKey,
    )
    ? header[0]
    : "";
}

/** Browser default tab advance inside `<pre>` (CSS `tab-size: 8`). */
const TAB_COLUMNS = 8;

/**
 * Estimates one line's rendered width in viewer columns: tabs advance to the
 * next tab stop and full-width scripts occupy roughly two cells. The viewer
 * sizes the scrollable area from the widest line so the horizontal scrollbar
 * stays stable while only a window of lines is mounted; wide scripts are
 * over-counted on purpose since a clipped line is worse than a little extra
 * scroll room.
 */
export function lineDisplayColumns(line: string): number {
  let columns = 0;
  for (let index = 0; index < line.length; index += 1) {
    const code = line.charCodeAt(index);
    if (code === 0x09) {
      columns += TAB_COLUMNS - (columns % TAB_COLUMNS);
      continue;
    }
    columns += isWideCodePoint(code) ? 2 : 1;
  }
  return columns;
}

/** Whether one UTF-16 code unit renders as a wide cell in a monospace run. */
function isWideCodePoint(code: number): boolean {
  return (
    (code >= 0x1100 && code <= 0x115f) ||
    (code >= 0x2e80 && code <= 0xa4cf) ||
    (code >= 0xac00 && code <= 0xd7a3) ||
    (code >= 0xf900 && code <= 0xfaff) ||
    (code >= 0xff01 && code <= 0xff60) ||
    (code >= 0xffe0 && code <= 0xffe6)
  );
}

/** Converts ripgrep's one-based UTF-8 byte column into a JavaScript UTF-16 string index. */
export function utf8ByteColumnToStringIndex(
  value: string,
  column: number,
): number {
  const targetOffset = Math.max(0, column - 1);
  let byteOffset = 0;
  let stringIndex = 0;
  for (const character of value) {
    const width = utf8Width(character.codePointAt(0) ?? 0);
    if (byteOffset + width > targetOffset) break;
    byteOffset += width;
    stringIndex += character.length;
  }
  return stringIndex;
}

/** Returns the encoded width of one Unicode scalar value in UTF-8. */
function utf8Width(codePoint: number): number {
  if (codePoint <= 0x7f) return 1;
  if (codePoint <= 0x7ff) return 2;
  if (codePoint <= 0xffff) return 3;
  return 4;
}

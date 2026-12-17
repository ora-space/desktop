/** A JSON string, kept whole so digits inside it are not taken for a number, or a number. */
const STRING_OR_NUMBER = /"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g;

/**
 * Rewrites a JSON document without changing the numbers in it.
 *
 * `JSON.parse` rounds integers beyond 2^53, which the backend stores exactly, so parsing a document
 * to edit one field would silently change others. `rewrite` sees such a number as an opaque string
 * and must leave it alone.
 */
export function rewriteJson<T>(
  text: string,
  rewrite: (value: T) => unknown,
): string {
  // Compared against decoded strings, so an escaped spelling of the marker cannot slip through.
  const plain = JSON.stringify(JSON.parse(text));
  let marker = "exact-number:";
  while (plain.includes(marker)) marker = `_${marker}`;

  const guarded = text.replace(STRING_OR_NUMBER, (token) =>
    token.startsWith('"') || String(Number(token)) === token
      ? token
      : `"${marker}${token}"`,
  );
  return JSON.stringify(rewrite(JSON.parse(guarded) as T)).replace(
    new RegExp(`"${marker}([^"]*)"`, "g"),
    "$1",
  );
}

/** Reports whether two JSON documents have the same content, however they are formatted. */
export function isSameJson(left: string, right: string): boolean {
  return (
    left === right ||
    rewriteJson(left, (value) => value) === rewriteJson(right, (value) => value)
  );
}

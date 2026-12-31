/**
 * Creates one cache per way of comparing paths and returns the one to use.
 *
 * The same transcript yields different results for a project on this computer, where two spellings
 * that differ in case are one file, and for a project on a server, where they are two. Whether a
 * project is on a server can also become known only after the first render.
 */
export function cachePerPathCase<Key extends object, Value>(): (
  matchCase: boolean,
) => WeakMap<Key, Value> {
  const caseSensitive = new WeakMap<Key, Value>();
  const caseInsensitive = new WeakMap<Key, Value>();
  return (matchCase) => (matchCase ? caseSensitive : caseInsensitive);
}

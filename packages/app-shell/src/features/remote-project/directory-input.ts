/** What the text in the directory field asks for. */
export type DirectoryQuery =
  /** No path yet: the text filters the suggestions by name. */
  | { kind: "suggest"; filter: string }
  /** A path: list `path` on the server, keeping names that start with `namePrefix`. */
  | { kind: "list"; path: string; namePrefix: string };

/** Reads the field. The last segment is still being typed, so it narrows its parent's listing. */
export function directoryQuery(text: string): DirectoryQuery {
  const input = text.trimStart();
  // Read like `chosenDirectory`, so that list and button agree on what the field names.
  if (input.trim() === "~") return { kind: "list", path: "~", namePrefix: "" };
  const slash = input.lastIndexOf("/");
  if (slash === -1) return { kind: "suggest", filter: input.trim() };
  return {
    kind: "list",
    path: slash === 0 ? "/" : input.slice(0, slash),
    namePrefix: input.slice(slash + 1),
  };
}

/** The field after going into `name` below the listed directory. */
export function enterDirectory(path: string, name: string): string {
  return path === "/" ? `/${name}/` : `${path}/${name}/`;
}

/** The field one level up from what is listed; null at the top. */
export function parentInput(path: string, home: string | null): string | null {
  if (path === "/") return null;
  // `~` hides where the home directory is, so going above it needs the real path.
  const absolute =
    home !== null && (path === "~" || path.startsWith("~/"))
      ? `${home}${path.slice(1)}`
      : path;
  const slash = absolute.lastIndexOf("/");
  if (slash === -1) return null;
  return slash === 0 ? "/" : `${absolute.slice(0, slash)}/`;
}

/** The directory the text names, or null while it does not name one. A whole server is none. */
export function chosenDirectory(text: string): string | null {
  const input = text.trim();
  if (!/^(\/|~\/|~$)/.test(input)) return null;
  const directory = input.replace(/\/+$/, "");
  return directory === "" ? null : directory;
}

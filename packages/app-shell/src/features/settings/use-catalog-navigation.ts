import { useCallback, useRef, useState } from "react";

type Position = { limit: number; collapsed: boolean };

export type CatalogNavigation = Position & {
  query: string;
  change: (patch: Partial<Position>) => void;
};

// Keep the browsing position in the pane while its editor or detail replaces the list.
// Search gets a fresh view without changing the groups the user folded while browsing.
export function useCatalogNavigation(query = "") {
  const [browse, setBrowse] = useState<ReadonlyMap<string, Position>>(
    new Map(),
  );
  const [search, setSearch] = useState({
    query,
    groups: new Map<string, Position>(),
  });
  if (search.query !== query) setSearch({ query, groups: new Map() });
  return (group = ""): CatalogNavigation => {
    const position = (query ? search.groups : browse).get(group) ?? {
      limit: 0,
      collapsed: false,
    };
    return {
      ...position,
      query,
      change: (patch: Partial<Position>) => {
        const apply = (groups: ReadonlyMap<string, Position>) =>
          new Map(groups).set(group, {
            ...position,
            ...groups.get(group),
            ...patch,
          });
        if (query)
          setSearch((current) =>
            current.query === query
              ? { query, groups: apply(current.groups) }
              : current,
          );
        else setBrowse(apply);
      },
    };
  };
}

/** A narrowed list starts at its first result. Remember the unfiltered offset before
 * the browser clamps it to a shorter result set, including while a detail replaces the list. */
export function useCatalogScroll(query: string, resetKey?: string) {
  const browseTop = useRef({ key: resetKey, top: 0 });
  return useCallback(
    (content: HTMLDivElement | null) => {
      const viewport = content?.closest<HTMLElement>(
        '[data-slot="scroll-area-viewport"]',
      );
      if (!viewport) return;
      if (browseTop.current.key !== resetKey)
        browseTop.current = { key: resetKey, top: 0 };
      viewport.scrollTop = query ? 0 : browseTop.current.top;
      if (query) return;
      const remember = () => {
        browseTop.current.top = viewport.scrollTop;
      };
      viewport.addEventListener("scroll", remember);
      return () => viewport.removeEventListener("scroll", remember);
    },
    [query, resetKey],
  );
}

import { useCallback, useRef, useState } from "react";

type Position = { page: number; collapsed: boolean };

export type CatalogNavigation = Position & {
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
      page: 0,
      collapsed: false,
    };
    return {
      ...position,
      change: (patch: Partial<Position>) => {
        const next = { ...position, ...patch };
        if (query)
          setSearch({ query, groups: new Map(search.groups).set(group, next) });
        else setBrowse(new Map(browse).set(group, next));
      },
    };
  };
}

/** A narrowed list starts at its first result. Remember the unfiltered offset before
 * the browser clamps it to a shorter result set, including while a detail replaces the list. */
export function useCatalogScroll(query: string) {
  const browseTop = useRef(0);
  return useCallback(
    (content: HTMLDivElement | null) => {
      const viewport = content?.closest<HTMLElement>(
        '[data-slot="scroll-area-viewport"]',
      );
      if (!viewport) return;
      viewport.scrollTop = query ? 0 : browseTop.current;
      if (query) return;
      const remember = () => {
        browseTop.current = viewport.scrollTop;
      };
      viewport.addEventListener("scroll", remember);
      return () => viewport.removeEventListener("scroll", remember);
    },
    [query],
  );
}

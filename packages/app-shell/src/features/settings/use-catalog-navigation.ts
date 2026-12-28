import { useState } from "react";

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

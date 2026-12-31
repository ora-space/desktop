import { findModelOption } from "@ora/chat";
import { useQuery } from "@tanstack/react-query";
import { create } from "zustand";
import { useContractsClient } from "../../contracts-client-context";

// A lone mode or thought-level control is not a model a user can confirm.
// Keep the legacy fallback only when the provider omitted its category.
export function managedModelOption(
  options: Parameters<typeof findModelOption>[0],
) {
  const option = findModelOption(options);
  return !option?.category || option.category === "model" ? option : null;
}

export const managedChatKey = ["session", "managed"] as const;
export function useManagedChats(poll = false) {
  const client = useContractsClient();
  return useQuery({
    queryKey: managedChatKey,
    queryFn: () => client.session.listManaged({}),
    retry: false,
    staleTime: 1000,
    refetchInterval: poll ? 3000 : false,
    refetchIntervalInBackground: false,
  });
}

// The host owns enforcement. Never persist a grant or copy one to a new version.
export const useManagedPermissions = create<{
  enabled: Set<string>;
  set: (id: string, enabled: boolean) => void;
}>((set) => ({
  enabled: new Set(),
  set: (id, value) =>
    set((state) => {
      const enabled = new Set(state.enabled);
      if (value) enabled.add(id);
      else enabled.delete(id);
      return { enabled };
    }),
}));

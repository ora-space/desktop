import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useContractsClient } from "../../contracts-client-context";
import { invalidatePluginQueries } from "../data/plugins";

/** Rescans installed packages and refreshes listings whose update status depends on them. */
export function usePluginScan() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () => client.plugin.scan({}),
    onSettled: () => invalidatePluginQueries(queryClient),
  });
}

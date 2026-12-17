import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { CloudConnection, CloudRevocation } from "@ora/contracts";
import { useContractsClient } from "../../contracts-client-context";
import { useOptionalPlatform } from "../../platform";
import { settingsKeys } from "../data/settings";

/**
 * Reads the host-owned Cloud connection and keeps it current: every change the host announces (a
 * sign-in finishing in the browser, a revoked token) replaces the cached connection, so nothing
 * derives state the host did not report. Pass `enabled: false` to skip it (an injected test user).
 */
export function useCloudConnectionQuery(enabled = true) {
  const client = useContractsClient();
  const platform = useOptionalPlatform();
  const queryClient = useQueryClient();
  const query = useQuery({
    queryKey: settingsKeys.cloudConnection,
    queryFn: () => client.cloudConnection.get({}),
    enabled,
  });

  const cloudConnection = platform?.cloudConnection;
  useEffect(() => {
    if (!enabled || cloudConnection === undefined) return;
    let disposed = false;
    let unsubscribe: (() => void) | undefined;
    void cloudConnection
      .onChanged((connection) => {
        if (!disposed)
          queryClient.setQueryData(settingsKeys.cloudConnection, connection);
      })
      .then((stop) => {
        if (disposed) stop();
        else unsubscribe = stop;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unsubscribe?.();
    };
  }, [enabled, cloudConnection, queryClient]);

  return query;
}

/**
 * Starts or cancels a sign-in from outside the Cloud settings (the sidebar's account chip). The host
 * answers with the new connection, which replaces the cached one.
 */
export function useCloudSignIn() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const adopt = (connection: CloudConnection) =>
    queryClient.setQueryData(settingsKeys.cloudConnection, connection);
  const start = useMutation({
    mutationFn: () => client.cloudConnection.startLogin({}),
    onSuccess: adopt,
  });
  const cancel = useMutation({
    mutationFn: () => client.cloudConnection.cancelLogin({}),
    onSuccess: adopt,
  });
  return {
    start: () => start.mutateAsync(),
    cancel: () => cancel.mutateAsync(),
    isPending: start.isPending || cancel.isPending,
  };
}

/**
 * Loads the host-owned Cloud connection and exposes its use cases. Every host answer replaces the
 * cached connection, as every announced change does (see {@link useCloudConnectionQuery}).
 */
export function useCloudConnection() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const query = useCloudConnectionQuery();
  const adopt = (connection: CloudConnection) =>
    queryClient.setQueryData(settingsKeys.cloudConnection, connection);
  // Whether the server confirmed revoking the token the latest sign-out or server change gave up.
  const [lastRevocation, setLastRevocation] = useState<CloudRevocation | null>(
    null,
  );

  const setServer = useMutation({
    mutationFn: (server: string | null) =>
      client.cloudConnection.setServer({ server }),
    onSuccess: (response) => {
      setLastRevocation(response.revocation);
      adopt(response.connection);
    },
  });
  const startLogin = useMutation({
    mutationFn: () => client.cloudConnection.startLogin({}),
    onSuccess: (connection) => {
      setLastRevocation(null);
      adopt(connection);
    },
  });
  const cancelLogin = useMutation({
    mutationFn: () => client.cloudConnection.cancelLogin({}),
    onSuccess: adopt,
  });
  const logout = useMutation({
    mutationFn: () => client.cloudConnection.logout({}),
    onSuccess: (response) => {
      setLastRevocation(response.revocation);
      adopt(response.connection);
    },
  });

  return {
    connection: query.data ?? null,
    isLoading: query.isPending,
    loadError: query.error,
    retry: query.refetch,
    saveServer: (server: string | null) => setServer.mutateAsync(server),
    saveError: setServer.error,
    isSavingServer: setServer.isPending,
    startLogin: () => startLogin.mutateAsync(),
    startError: startLogin.error,
    cancelLogin: () => cancelLogin.mutateAsync(),
    logout: () => logout.mutateAsync(),
    lastRevocation,
    isBusy:
      setServer.isPending ||
      startLogin.isPending ||
      cancelLogin.isPending ||
      logout.isPending,
  };
}

export type CloudConnectionController = ReturnType<typeof useCloudConnection>;

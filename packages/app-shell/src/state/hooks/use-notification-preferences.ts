import { useCallback, useRef } from "react";
import type { NotificationPreferences } from "@ora/contracts";
import {
  useIsMutating,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useContractsClient } from "../../contracts-client-context";
import { settingsKeys } from "../data/settings";

/** Loads and updates the chat and workflow reminder preferences through the contracts client. */
export function useNotificationPreferences() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const submissionPending = useRef(false);
  const query = useQuery({
    queryKey: settingsKeys.notificationPreferences,
    queryFn: () => client.notificationPreferences.get({}),
  });
  const mutation = useMutation({
    mutationKey: settingsKeys.notificationPreferencesSave,
    mutationFn: (preferences: NotificationPreferences) =>
      client.notificationPreferences.set({ preferences }),
    onSuccess: (response) => {
      // The stored value stays authoritative: a rejected write must not leave a switch
      // showing a choice that reminders will not follow.
      queryClient.setQueryData(settingsKeys.notificationPreferences, response);
    },
  });
  // A save started by a settings page that has since unmounted still counts: a remounted page
  // reads the cached value, and a second whole-value write would overwrite the first one.
  const savesInFlight = useIsMutating({
    mutationKey: settingsKeys.notificationPreferencesSave,
  });
  const current = query.data?.preferences;
  const submit = useCallback(
    (patch: Partial<NotificationPreferences>) => {
      if (
        current === undefined ||
        submissionPending.current ||
        queryClient.isMutating({
          mutationKey: settingsKeys.notificationPreferencesSave,
        }) > 0
      ) {
        return;
      }

      // One write at a time: the whole value is replaced, so a second switch flipped
      // before the first write settles would otherwise race on a stale base.
      submissionPending.current = true;
      mutation.mutate(
        { ...current, ...patch },
        {
          onSettled: () => {
            submissionPending.current = false;
          },
        },
      );
    },
    [current, mutation, queryClient],
  );

  return {
    preferences: current,
    isLoading: query.isPending,
    loadError: query.error,
    isSaving: savesInFlight > 0,
    updateError: mutation.error,
    submit,
    retry: query.refetch,
  };
}

export type NotificationPreferencesController = ReturnType<
  typeof useNotificationPreferences
>;

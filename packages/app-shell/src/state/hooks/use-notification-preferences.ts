import { useCallback, useRef } from "react";
import type { NotificationPreferences } from "@ora/contracts";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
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
    mutationFn: (preferences: NotificationPreferences) =>
      client.notificationPreferences.set({ preferences }),
    onSuccess: (response) => {
      // The stored value stays authoritative: a rejected write must not leave a switch
      // showing a choice that reminders will not follow.
      queryClient.setQueryData(settingsKeys.notificationPreferences, response);
    },
  });
  const current = query.data?.preferences;
  const submit = useCallback(
    (patch: Partial<NotificationPreferences>) => {
      if (current === undefined || submissionPending.current) return;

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
    [current, mutation],
  );

  return {
    preferences: current,
    isLoading: query.isPending,
    loadError: query.error,
    isSaving: mutation.isPending,
    updateError: mutation.error,
    submit,
    retry: query.refetch,
  };
}

export type NotificationPreferencesController = ReturnType<
  typeof useNotificationPreferences
>;
